use std::{
    collections::BTreeMap,
    future::{pending, poll_fn},
    io,
    path::Path,
    process::ExitStatus,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    task::Poll,
    time::Duration,
};

use teatime_protocol::{
    ANSI_DISPLAY, ErrorCode, FrameReader, HISTORY, Incoming, MAX_SESSIONS, Message, Name,
    SessionInfo, Size, VERSION, invalid, write_frame,
};
use teatime_unix::verify_peer;
use tokio::{
    io::AsyncWrite,
    net::UnixStream,
    signal::unix::{SignalKind, signal},
    sync::{Notify, mpsc, oneshot, watch},
    task::{Id, JoinSet},
    time::{Instant, sleep, timeout, timeout_at},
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
    task: Id,
    commands: mpsc::Sender<Command>,
    stop: watch::Sender<()>,
    finished: watch::Sender<Option<bool>>,
}

#[derive(Default)]
struct Sessions {
    sessions: BTreeMap<Name, Entry>,
    tasks: JoinSet<io::Result<ExitStatus>>,
}

#[derive(Default)]
struct Registry {
    state: Mutex<Sessions>,
    spawn: tokio::sync::Mutex<()>,
    spawned: Notify,
}

impl Registry {
    fn lock(&self) -> MutexGuard<'_, Sessions> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn reap(&self) -> Option<bool> {
        poll_fn(|cx| {
            let mut state = self.lock();
            let joined = match state.tasks.poll_join_next_with_id(cx) {
                Poll::Ready(Some(joined)) => joined,
                Poll::Ready(None) => return Poll::Ready(None),
                Poll::Pending => return Poll::Pending,
            };
            let id = joined
                .as_ref()
                .map_or_else(|error| error.id(), |(id, _)| *id);
            let entry = state
                .sessions
                .iter()
                .find_map(|(name, entry)| (entry.task == id).then(|| name.clone()))
                .and_then(|name| state.sessions.remove_entry(&name));
            drop(state);
            let Some((name, entry)) = entry else {
                tracing::error!(task = %id, "finished session missing from registry");
                return Poll::Ready(Some(false));
            };
            let success = matches!(joined, Ok((_, Ok(_))));
            entry.finished.send_replace(Some(success));
            let pid = entry.pid;
            match joined {
                Ok((_, Ok(status))) => {
                    tracing::info!(session = %name, pid, %status, "session exited")
                }
                Ok((_, Err(error))) => {
                    tracing::error!(session = %name, pid, %error, "session cleanup failed")
                }
                Err(error) => tracing::error!(session = %name, pid, %error, "session task failed"),
            }
            Poll::Ready(Some(success))
        })
        .await
    }
}

type Shared = Arc<Registry>;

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
            _ = registry.spawned.notified() => {}
            Some(_) = registry.reap() => {}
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
                    connection_id = connection_id.wrapping_add(1);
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
                    retry_accept.as_mut().reset(Instant::now() + Duration::from_millis(100));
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
    let mut failed = false;
    while let Some(success) = registry.reap().await {
        failed |= !success;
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
    mut shutdown: watch::Receiver<bool>,
) -> Result<(), Fault> {
    // Keep the openpty/CLOEXEC interval serialized without blocking registry operations.
    let _spawn = tokio::select! {
        biased;
        _ = shutdown.changed() => return Err(Fault::new(ErrorCode::System, "daemon is shutting down")),
        result = timeout(IO_TIMEOUT, registry.spawn.lock()) => {
            result.map_err(|_| Fault::new(ErrorCode::Capacity, "PTY spawn is stalled"))?
        }
    };
    if *shutdown.borrow() {
        return Err(Fault::new(ErrorCode::System, "daemon is shutting down"));
    }
    {
        let state = registry.lock();
        if state.sessions.contains_key(&name) {
            return Err(Fault::new(ErrorCode::Exists, "session already exists"));
        }
        if state.sessions.len() >= MAX_SESSIONS {
            return Err(Fault::new(ErrorCode::Capacity, "session limit reached"));
        }
    }
    // The connection task owns this operation through publication, even on shutdown.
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
    let (finished, _) = watch::channel(None);
    let (stop, stopping) = watch::channel(());
    let mut state = registry.lock();
    let task = state
        .tasks
        .spawn(session::run(pty, inbox, shutdown, stopping))
        .id();
    state.sessions.insert(
        name.clone(),
        Entry {
            pid,
            task,
            commands,
            stop,
            finished,
        },
    );
    drop(state);
    registry.spawned.notify_one();
    tracing::info!(session = %name, pid, "session created");
    Ok(())
}

fn lookup(registry: &Registry, name: &Name) -> Result<Entry, Fault> {
    registry
        .lock()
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

async fn kill(registry: &Registry, name: &Name) -> Result<(), Fault> {
    let entry = lookup(registry, name)?;
    let mut finished = entry.finished.subscribe();
    entry.stop.send_replace(());
    match timeout(IO_TIMEOUT, finished.wait_for(Option::is_some)).await {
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
    let capabilities = match hello {
        Message::Hello {
            min,
            max,
            capabilities,
        } if min <= VERSION && max >= VERSION && capabilities & ANSI_DISPLAY != 0 => {
            Ok(capabilities & (ANSI_DISPLAY | HISTORY))
        }
        Message::Hello { .. } => Err(Fault::new(
            ErrorCode::Incompatible,
            "requires protocol v1 and ANSI display",
        )),
        _ => Err(Fault::new(ErrorCode::Invalid, "expected Hello")),
    };
    let capabilities = match capabilities {
        Ok(capabilities) => capabilities,
        Err(fault) => return send(&mut writer, fault.message()).await,
    };
    send(
        &mut writer,
        Message::Welcome {
            version: VERSION,
            capabilities,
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
            let state = registry.lock();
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
        Message::Kill(name) => tokio::select! {
            biased;
            _ = shutdown.changed() => return Ok(()),
            result = kill(&registry, &name) => result.map(|()| Message::Ok),
        },
        Message::History { name, lines } if capabilities & HISTORY != 0 => tokio::select! {
            biased;
            _ = shutdown.changed() => return Ok(()),
            result = history(&registry, &name, lines) => result.map(Message::HistoryText),
        },
        Message::Attach { name, size } => match lookup(&registry, &name) {
            Ok(entry) => {
                return tokio::select! {
                    biased;
                    _ = shutdown.changed() => Ok(()),
                    result = attach(id, size, entry, &mut reader, &mut writer) => result,
                };
            }
            Err(fault) => Err(fault),
        },
        _ => Err(Fault::new(
            ErrorCode::Invalid,
            "expected New, List, Attach, Kill or negotiated History",
        )),
    };
    send(&mut writer, response.unwrap_or_else(Fault::message)).await
}

async fn history(registry: &Registry, name: &Name, lines: u16) -> Result<String, Fault> {
    let entry = lookup(registry, name)?;
    let (respond, reply) = oneshot::channel();
    send_command(&entry, Command::History(lines, respond)).await?;
    timeout(IO_TIMEOUT, reply)
        .await
        .map_err(|_| Fault::new(ErrorCode::Capacity, "history request timed out"))?
        .map_err(|_| Fault::gone())
}

async fn attach(
    id: u64,
    size: Size,
    entry: Entry,
    reader: &mut FrameReader<tokio::net::unix::OwnedReadHalf>,
    writer: &mut tokio::net::unix::OwnedWriteHalf,
) -> io::Result<()> {
    let (events, mut display) = mpsc::channel(DISPLAY_QUEUE);
    let (done, ready) = oneshot::channel();
    let (lagging, lagged) = oneshot::channel();
    let exchange = async {
        if let Err(fault) = send_command(
            &entry,
            Command::Attach {
                id,
                size,
                events,
                done,
                lagging,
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
        let mut deadline = None;
        loop {
            tokio::select! {
                event = display.recv() => {
                    let Some(event) = event else { return Ok(()) };
                    let final_event = matches!(event, Message::Exit(_) | Message::Error { .. });
                    send(writer, event).await?;
                    if final_event {
                        return Ok(());
                    }
                }
                request = async {
                    if deadline.is_none() && !reader.start().await? {
                        return Ok(None);
                    }
                    let end = *deadline.get_or_insert_with(|| Instant::now() + IO_TIMEOUT);
                    timeout_at(end, reader.read()).await?
                } => {
                    deadline = None;
                    let result = match request? {
                        Some(Message::Input(bytes)) => send_command(&entry, Command::Input(id, bytes)).await,
                        Some(Message::Resize(size)) => send_command(&entry, Command::Resize(id, size)).await,
                        Some(Message::Detach) => {
                            let (done, detached) = oneshot::channel();
                            match send_command(&entry, Command::Detach(id, done)).await {
                                Ok(()) if timeout(IO_TIMEOUT, detached).await?.is_ok() => {
                                    return send(writer, Message::Ok).await;
                                }
                                Ok(()) => Err(Fault::gone()),
                                Err(fault) => Err(fault),
                            }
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
    };
    tokio::select! {
        biased;
        _ = async {
            if lagged.await.is_err() {
                // A normal detach or shell exit still allows queued frames to be sent.
                pending::<()>().await;
            }
        } => Ok(()),
        result = exchange => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn session_task_failure_releases_registry_entry_and_notifies_waiters() {
        let registry = Registry::default();
        let name = "failed".parse::<Name>().unwrap();
        let (finished, mut result) = watch::channel(None);
        {
            let mut state = registry.lock();
            let task = state
                .tasks
                .spawn(async { panic!("injected task failure") })
                .id();
            let (commands, _) = mpsc::channel(1);
            let (stop, _) = watch::channel(());
            state.sessions.insert(
                name.clone(),
                Entry {
                    pid: 1,
                    task,
                    commands,
                    stop,
                    finished,
                },
            );
        }
        assert_eq!(registry.reap().await, Some(false));
        assert_eq!(
            *result.wait_for(Option::is_some).await.unwrap(),
            Some(false)
        );
        assert_eq!(
            lookup(&registry, &name).err().unwrap().code,
            ErrorCode::Missing
        );
        assert_eq!(registry.reap().await, None);
    }
}
