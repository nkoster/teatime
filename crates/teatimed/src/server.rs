use std::{
    collections::BTreeMap,
    fs::File,
    future::{pending, poll_fn},
    io,
    path::Path,
    process::ExitStatus,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU16, Ordering},
    },
    task::Poll,
    time::Duration,
};

use teatime_protocol::{
    AGENT_IO, ANSI_DISPLAY, DEFAULT_SCROLLBACK_LINES, ErrorCode, FrameReader, HISTORY, Incoming,
    MAX_PANES, MAX_SCROLLBACK_LINES, MAX_SESSIONS, MULTI_ATTACH, MULTIPLEX, Message, Name,
    PaneInput, PaneTarget, SCROLLBACK, SCROLLBACK_PAGE, SERVER_CONTROL, ScrollbackPosition,
    ServerStatus, SessionInfo, SessionLayout, Size, SplitAxis, TERMINAL_META, VERSION,
    WORKING_DIRECTORY, invalid, write_frame,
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
    layout::ServerSession,
    pty::Pty,
    session::{self, Command, RowSource},
    socket::Socket,
    terminal::SearchOutcome,
};

const MAX_CONNECTIONS: usize = 64;
const COMMAND_QUEUE: usize = 16;
const DISPLAY_QUEUE: usize = 16;
const IO_TIMEOUT: Duration = Duration::from_secs(5);
const DIRECTORY_TIMEOUT: Duration = Duration::from_millis(250);

#[derive(Clone)]
struct PaneEntry {
    session: Name,
    pane_id: u32,
    pid: u32,
    task: Id,
    commands: mpsc::Sender<Command>,
    stop: watch::Sender<()>,
    finished: watch::Sender<Option<bool>>,
    attachments: Arc<AtomicU16>,
}

struct Sessions {
    sessions: BTreeMap<Name, ServerSession>,
    panes: BTreeMap<u32, PaneEntry>,
    tasks: JoinSet<io::Result<ExitStatus>>,
    next_window_id: u32,
    next_pane_id: u32,
}

impl Default for Sessions {
    fn default() -> Self {
        Self {
            sessions: BTreeMap::new(),
            panes: BTreeMap::new(),
            tasks: JoinSet::new(),
            next_window_id: 1,
            next_pane_id: 1,
        }
    }
}

impl Sessions {
    fn alloc_window_id(&mut self) -> Result<u32, Fault> {
        let id = self.next_window_id;
        self.next_window_id = id
            .checked_add(1)
            .ok_or_else(|| Fault::new(ErrorCode::Capacity, "window ID space exhausted"))?;
        Ok(id)
    }

    fn alloc_pane_id(&mut self) -> Result<u32, Fault> {
        let id = self.next_pane_id;
        self.next_pane_id = id
            .checked_add(1)
            .ok_or_else(|| Fault::new(ErrorCode::Capacity, "pane ID space exhausted"))?;
        Ok(id)
    }

    fn active_pane(&self, name: &Name) -> Result<PaneEntry, Fault> {
        let session = self.sessions.get(name).ok_or_else(Fault::gone)?;
        let pane_id = session.active_pane_id().ok_or_else(Fault::gone)?;
        self.panes.get(&pane_id).cloned().ok_or_else(Fault::gone)
    }

    fn target(&self, target: &PaneTarget) -> Result<PaneEntry, Fault> {
        match target {
            PaneTarget::Session(name) => self.active_pane(name),
            PaneTarget::Pane(pane_id) => self
                .panes
                .get(pane_id)
                .cloned()
                .ok_or_else(|| Fault::new(ErrorCode::Missing, "pane no longer exists")),
        }
    }

    fn session_layout(&self, name: &Name) -> Result<SessionLayout, Fault> {
        let session = self.sessions.get(name).ok_or_else(Fault::gone)?;
        let meta: BTreeMap<u32, (u32, u16)> = session
            .all_pane_ids()
            .into_iter()
            .filter_map(|id| {
                self.panes
                    .get(&id)
                    .map(|p| (id, (p.pid, p.attachments.load(Ordering::Relaxed))))
            })
            .collect();
        Ok(session.to_protocol(name.clone(), &meta))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ServerConfig {
    pub scrollback_lines: u32,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            scrollback_lines: DEFAULT_SCROLLBACK_LINES,
        }
    }
}

struct Registry {
    state: Mutex<Sessions>,
    spawn: tokio::sync::Mutex<()>,
    spawned: Notify,
    started: Instant,
    connections: AtomicU16,
    stop: watch::Sender<bool>,
    scrollback_lines: usize,
}

impl Registry {
    fn new(stop: watch::Sender<bool>, scrollback_lines: usize) -> Self {
        Self {
            state: Mutex::default(),
            spawn: tokio::sync::Mutex::new(()),
            spawned: Notify::new(),
            started: Instant::now(),
            connections: AtomicU16::new(0),
            stop,
            scrollback_lines: scrollback_lines.min(MAX_SCROLLBACK_LINES as usize),
        }
    }

    fn status(&self) -> ServerStatus {
        let session_count = u16::try_from(self.lock().sessions.len()).unwrap_or(u16::MAX);
        ServerStatus {
            pid: std::process::id(),
            uptime_secs: self.started.elapsed().as_secs(),
            session_count,
            max_sessions: MAX_SESSIONS as u16,
            connection_count: self.connections.load(Ordering::Relaxed),
            max_connections: MAX_CONNECTIONS as u16,
        }
    }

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
            let pane_entry = state
                .panes
                .iter()
                .find_map(|(pane_id, entry)| (entry.task == id).then_some(*pane_id))
                .and_then(|pane_id| state.panes.remove_entry(&pane_id));
            let Some((pane_id, entry)) = pane_entry else {
                drop(state);
                tracing::error!(task = %id, "finished pane missing from registry");
                return Poll::Ready(Some(false));
            };
            let empty = state
                .sessions
                .get_mut(&entry.session)
                .is_some_and(|session| session.remove_pane(pane_id));
            if empty {
                state.sessions.remove(&entry.session);
            }
            drop(state);

            let success = matches!(joined, Ok((_, Ok(_))));
            entry.finished.send_replace(Some(success));
            let pid = entry.pid;
            match joined {
                Ok((_, Ok(status))) => {
                    tracing::info!(session = %entry.session, pane = pane_id, pid, %status, "pane exited")
                }
                Ok((_, Err(error))) => {
                    tracing::error!(session = %entry.session, pane = pane_id, pid, %error, "pane cleanup failed")
                }
                Err(error) => {
                    tracing::error!(session = %entry.session, pane = pane_id, pid, %error, "pane task failed")
                }
            }
            Poll::Ready(Some(success))
        })
        .await
    }
}

type Shared = Arc<Registry>;

struct ConnectionGuard(Shared);

impl ConnectionGuard {
    fn enter(registry: Shared) -> Self {
        registry.connections.fetch_add(1, Ordering::Relaxed);
        Self(registry)
    }
}

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        self.0.connections.fetch_sub(1, Ordering::Relaxed);
    }
}

pub async fn serve(path: &Path) -> io::Result<()> {
    serve_with_config(path, ServerConfig::default()).await
}

pub async fn serve_with_config(path: &Path, config: ServerConfig) -> io::Result<()> {
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let mut hangup = signal(SignalKind::hangup())?;
    let socket = Socket::bind(path).await?;
    let (stop_tx, mut stop_rx) = watch::channel(false);
    let registry = Arc::new(Registry::new(stop_tx, config.scrollback_lines as usize));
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
            _ = stop_rx.wait_for(|requested| *requested) => break,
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
                        let _guard = ConnectionGuard::enter(registry.clone());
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

async fn spawn_pty<'a>(
    registry: &'a Registry,
    shutdown: &mut watch::Receiver<bool>,
    session_name: &Name,
    precheck: impl FnOnce(&Sessions) -> Result<Option<PaneEntry>, Fault>,
) -> Result<(tokio::sync::MutexGuard<'a, ()>, Pty), Fault> {
    let spawn_guard = tokio::select! {
        biased;
        _ = shutdown.changed() => return Err(Fault::new(ErrorCode::System, "daemon is shutting down")),
        result = timeout(IO_TIMEOUT, registry.spawn.lock()) => {
            result.map_err(|_| Fault::new(ErrorCode::Capacity, "PTY spawn is stalled"))?
        }
    };
    if *shutdown.borrow() {
        return Err(Fault::new(ErrorCode::System, "daemon is shutting down"));
    }
    let source = {
        let state = registry.lock();
        if state.panes.len() >= MAX_PANES {
            return Err(Fault::new(ErrorCode::Capacity, "pane limit reached"));
        }
        precheck(&state)?
    };
    let directory = match source {
        Some(entry) => tokio::select! {
            biased;
            _ = shutdown.changed() => return Err(Fault::new(ErrorCode::System, "daemon is shutting down")),
            directory = working_directory(entry) => directory,
        },
        None => None,
    };
    let spawned = tokio::task::spawn_blocking(move || Pty::spawn(Size::DEFAULT, directory)).await;
    let pty = match spawned {
        Ok(Ok(pty)) => pty,
        Ok(Err(error)) => {
            tracing::warn!(session = %session_name, %error, "PTY shell spawn failed");
            return Err(Fault::new(ErrorCode::System, "could not spawn PTY shell"));
        }
        Err(error) => {
            tracing::error!(session = %session_name, %error, "PTY spawn task failed");
            return Err(Fault::new(ErrorCode::System, "PTY spawn task failed"));
        }
    };
    Ok((spawn_guard, pty))
}

async fn working_directory(entry: PaneEntry) -> Option<File> {
    let (reply, result) = oneshot::channel();
    entry
        .commands
        .try_send(Command::WorkingDirectory(reply))
        .ok()?;
    timeout(DIRECTORY_TIMEOUT, result).await.ok()?.ok()?
}

fn publish_pane(
    state: &mut Sessions,
    session_name: &Name,
    pty: Pty,
    shutdown: watch::Receiver<bool>,
    scrollback_lines: usize,
) -> Result<(u32, u32), Fault> {
    let pane_id = state.alloc_pane_id()?;
    let pid = pty.pid as u32;
    let (commands, inbox) = mpsc::channel(COMMAND_QUEUE);
    let (finished, _) = watch::channel(None);
    let (stop, stopping) = watch::channel(());
    let attachments = Arc::new(AtomicU16::new(0));
    let task = state
        .tasks
        .spawn(session::run(
            pty,
            inbox,
            shutdown,
            stopping,
            attachments.clone(),
            scrollback_lines,
        ))
        .id();
    state.panes.insert(
        pane_id,
        PaneEntry {
            session: session_name.clone(),
            pane_id,
            pid,
            task,
            commands,
            stop,
            finished,
            attachments,
        },
    );
    Ok((pane_id, pid))
}

async fn create(
    name: Name,
    source: Option<PaneTarget>,
    registry: Shared,
    mut shutdown: watch::Receiver<bool>,
) -> Result<(), Fault> {
    let (_spawn_guard, pty) = spawn_pty(&registry, &mut shutdown, &name, |state| {
        if state.sessions.contains_key(&name) {
            return Err(Fault::new(ErrorCode::Exists, "session already exists"));
        }
        if state.sessions.len() >= MAX_SESSIONS {
            return Err(Fault::new(ErrorCode::Capacity, "session limit reached"));
        }
        Ok(source.as_ref().and_then(|target| state.target(target).ok()))
    })
    .await?;

    let (window_id, pane_id, pid) = {
        let mut state = registry.lock();
        let window_id = state.alloc_window_id()?;
        let (pane_id, pid) =
            publish_pane(&mut state, &name, pty, shutdown, registry.scrollback_lines)?;
        state
            .sessions
            .insert(name.clone(), ServerSession::new(window_id, pane_id));
        (window_id, pane_id, pid)
    };
    registry.spawned.notify_one();
    tracing::info!(session = %name, window = window_id, pane = pane_id, pid, "session created");
    Ok(())
}

async fn split_pane(
    session_name: Name,
    target_pane_id: u32,
    axis: SplitAxis,
    registry: Shared,
    mut shutdown: watch::Receiver<bool>,
) -> Result<(u32, u32, u32), Fault> {
    let (_spawn_guard, pty) = spawn_pty(&registry, &mut shutdown, &session_name, |state| {
        let session = state.sessions.get(&session_name).ok_or_else(Fault::gone)?;
        session.can_split(target_pane_id)?;
        Ok(state.panes.get(&target_pane_id).cloned())
    })
    .await?;

    let published = {
        let mut state = registry.lock();
        let can_still = state
            .sessions
            .get(&session_name)
            .ok_or_else(Fault::gone)
            .and_then(|s| s.can_split(target_pane_id));
        match can_still {
            Ok(_) => {
                let (pane_id, pid) = publish_pane(
                    &mut state,
                    &session_name,
                    pty,
                    shutdown,
                    registry.scrollback_lines,
                )?;
                let window_id = state
                    .sessions
                    .get_mut(&session_name)
                    .ok_or_else(Fault::gone)?
                    .apply_split(target_pane_id, pane_id, axis)?;
                Ok((window_id, pane_id, pid))
            }
            Err(fault) => Err((fault, pty)),
        }
    };
    let (window_id, pane_id, pid) = match published {
        Ok(ids) => ids,
        Err((fault, mut pty)) => {
            let _ = pty.terminate().await;
            return Err(fault);
        }
    };
    registry.spawned.notify_one();
    tracing::info!(
        session = %session_name,
        window = window_id,
        pane = pane_id,
        pid,
        "pane split created"
    );
    Ok((window_id, pane_id, pid))
}

async fn new_window(
    session_name: Name,
    title: String,
    registry: Shared,
    mut shutdown: watch::Receiver<bool>,
) -> Result<(u32, u32, u32), Fault> {
    let (_spawn_guard, pty) = spawn_pty(&registry, &mut shutdown, &session_name, |state| {
        let session = state.sessions.get(&session_name).ok_or_else(Fault::gone)?;
        session.can_add_window()?;
        Ok(state.active_pane(&session_name).ok())
    })
    .await?;

    let published = {
        let mut state = registry.lock();
        let can_still = state
            .sessions
            .get(&session_name)
            .ok_or_else(Fault::gone)
            .and_then(|s| s.can_add_window());
        match can_still {
            Ok(()) => {
                let window_id = state.alloc_window_id()?;
                let (pane_id, pid) = publish_pane(
                    &mut state,
                    &session_name,
                    pty,
                    shutdown,
                    registry.scrollback_lines,
                )?;
                state
                    .sessions
                    .get_mut(&session_name)
                    .ok_or_else(Fault::gone)?
                    .add_window(window_id, title, pane_id)?;
                Ok((window_id, pane_id, pid))
            }
            Err(fault) => Err((fault, pty)),
        }
    };
    let (window_id, pane_id, pid) = match published {
        Ok(ids) => ids,
        Err((fault, mut pty)) => {
            let _ = pty.terminate().await;
            return Err(fault);
        }
    };
    registry.spawned.notify_one();
    tracing::info!(
        session = %session_name,
        window = window_id,
        pane = pane_id,
        pid,
        "window created"
    );
    Ok((window_id, pane_id, pid))
}

fn lookup_session_pane(registry: &Registry, name: &Name) -> Result<PaneEntry, Fault> {
    registry.lock().active_pane(name)
}

fn lookup_pane(registry: &Registry, pane_id: u32) -> Result<PaneEntry, Fault> {
    registry.lock().target(&PaneTarget::Pane(pane_id))
}

async fn send_command(entry: &PaneEntry, command: Command) -> Result<(), Fault> {
    match timeout(IO_TIMEOUT, entry.commands.send(command)).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(_)) => Err(Fault::gone()),
        Err(_) => Err(Fault::new(
            ErrorCode::Capacity,
            "session command queue is stalled",
        )),
    }
}

async fn kill_session(registry: &Registry, name: &Name) -> Result<(), Fault> {
    let entries: Vec<PaneEntry> = {
        let state = registry.lock();
        let session = state.sessions.get(name).ok_or_else(Fault::gone)?;
        session
            .all_pane_ids()
            .into_iter()
            .filter_map(|id| state.panes.get(&id).cloned())
            .collect()
    };
    if entries.is_empty() {
        return Err(Fault::gone());
    }
    let mut waiters: Vec<_> = entries.iter().map(|e| e.finished.subscribe()).collect();
    for entry in &entries {
        entry.stop.send_replace(());
    }
    for waiter in &mut waiters {
        match timeout(IO_TIMEOUT, waiter.wait_for(Option::is_some)).await {
            Ok(Ok(result)) if *result == Some(true) => {}
            _ => {
                return Err(Fault::new(
                    ErrorCode::System,
                    "could not confirm shell reaping",
                ));
            }
        }
    }
    Ok(())
}

async fn close_pane(registry: &Registry, name: &Name, pane_id: u32) -> Result<(), Fault> {
    let entry = {
        let state = registry.lock();
        let session = state.sessions.get(name).ok_or_else(Fault::gone)?;
        if !session.contains_pane(pane_id) {
            return Err(Fault::new(
                ErrorCode::Missing,
                "pane does not exist in session",
            ));
        }
        state.panes.get(&pane_id).cloned().ok_or_else(Fault::gone)?
    };
    let mut finished = entry.finished.subscribe();
    entry.stop.send_replace(());
    match timeout(IO_TIMEOUT, finished.wait_for(Option::is_some)).await {
        Ok(Ok(result)) if *result == Some(true) => Ok(()),
        _ => Err(Fault::new(
            ErrorCode::System,
            "could not confirm pane reaping",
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
    let supported = ANSI_DISPLAY
        | HISTORY
        | SERVER_CONTROL
        | MULTI_ATTACH
        | MULTIPLEX
        | SCROLLBACK
        | TERMINAL_META
        | AGENT_IO
        | SCROLLBACK_PAGE
        | WORKING_DIRECTORY;
    let capabilities = match hello {
        Message::Hello {
            min,
            max,
            capabilities,
        } if min <= VERSION && max >= VERSION && capabilities & ANSI_DISPLAY != 0 => {
            Ok(capabilities & supported)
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
    let multiplex = capabilities & MULTIPLEX != 0;
    let scrollback_cap = capabilities & SCROLLBACK != 0;
    let response = match request {
        Message::New(name) => create(name, None, registry, shutdown)
            .await
            .map(|()| Message::Ok),
        Message::NewFrom { name, source } if capabilities & WORKING_DIRECTORY != 0 => {
            create(name, Some(source), registry, shutdown)
                .await
                .map(|()| Message::Ok)
        }
        Message::List => {
            let state = registry.lock();
            Ok(Message::Sessions(
                state
                    .sessions
                    .iter()
                    .filter_map(|(name, session)| {
                        let pane_id = session.active_pane_id()?;
                        let pid = state.panes.get(&pane_id)?.pid;
                        Some(SessionInfo {
                            name: name.clone(),
                            pid,
                        })
                    })
                    .collect(),
            ))
        }
        Message::Kill(name) => tokio::select! {
            biased;
            _ = shutdown.changed() => return Ok(()),
            result = kill_session(&registry, &name) => result.map(|()| Message::Ok),
        },
        Message::History { name, lines } if capabilities & HISTORY != 0 => tokio::select! {
            biased;
            _ = shutdown.changed() => return Ok(()),
            result = history(&registry, &name, lines) => result.map(Message::HistoryText),
        },
        Message::ScrollbackQuery {
            target,
            offset,
            limit,
        } if scrollback_cap => tokio::select! {
            biased;
            _ = shutdown.changed() => return Ok(()),
            result = read_rows(&registry, &target, RowSource::Scrollback, offset, limit) => result,
        },
        Message::ScrollbackPageQuery {
            target,
            position,
            before,
            limit,
        } if capabilities & SCROLLBACK_PAGE != 0 => tokio::select! {
            biased;
            _ = shutdown.changed() => return Ok(()),
            result = read_scrollback_page(&registry, &target, position, before, limit) => result,
        },
        Message::Capture {
            target,
            offset,
            limit,
            history,
        } if capabilities & AGENT_IO != 0 => tokio::select! {
            biased;
            _ = shutdown.changed() => return Ok(()),
            result = read_rows(&registry, &target, RowSource::Capture { history }, offset, limit) => result,
        },
        Message::SendPaneInput { pane_id, input } if capabilities & AGENT_IO != 0 => {
            tokio::select! {
                biased;
                _ = shutdown.changed() => return Ok(()),
                result = send_pane_input(&registry, pane_id, input) => result.map(|()| Message::Ok),
            }
        }
        Message::SearchQuery {
            target,
            query,
            flags,
            max_matches,
        } if scrollback_cap => tokio::select! {
            biased;
            _ = shutdown.changed() => return Ok(()),
            result = search_pane(&registry, &target, query, flags, max_matches) => {
                result.map(|outcome| {
                    Message::SearchResults {
                        total_scrollback: outcome.total_scrollback,
                        screen_rows: outcome.screen_rows,
                        truncated: outcome.truncated,
                        hits: outcome.hits,
                    }
                })
            }
        },
        Message::Status if capabilities & SERVER_CONTROL != 0 => {
            Ok(Message::ServerStatus(registry.status()))
        }
        Message::Shutdown if capabilities & SERVER_CONTROL != 0 => {
            send(&mut writer, Message::Ok).await?;
            tracing::info!(connection = id, "shutdown requested by client");
            registry.stop.send_replace(true);
            return Ok(());
        }
        Message::LayoutQuery(name) if multiplex => {
            registry.lock().session_layout(&name).map(Message::Layout)
        }
        Message::SplitPane {
            session,
            pane_id,
            axis,
        } if multiplex => split_pane(session, pane_id, axis, registry, shutdown)
            .await
            .map(|(window_id, pane_id, pid)| Message::PaneCreated {
                window_id,
                pane_id,
                pid,
            }),
        Message::NewWindow { session, title } if multiplex => {
            new_window(session, title, registry, shutdown)
                .await
                .map(|(window_id, pane_id, pid)| Message::PaneCreated {
                    window_id,
                    pane_id,
                    pid,
                })
        }
        Message::ClosePane { session, pane_id } if multiplex => tokio::select! {
            biased;
            _ = shutdown.changed() => return Ok(()),
            result = close_pane(&registry, &session, pane_id) => result.map(|()| Message::Ok),
        },
        Message::SelectPane {
            session,
            window_id,
            pane_id,
        } if multiplex => {
            let mut state = registry.lock();
            state
                .sessions
                .get_mut(&session)
                .ok_or_else(Fault::gone)
                .and_then(|s| s.select_pane(window_id, pane_id))
                .map(|()| Message::Ok)
        }
        Message::RenameWindow {
            session,
            window_id,
            title,
        } if multiplex => {
            let mut state = registry.lock();
            state
                .sessions
                .get_mut(&session)
                .ok_or_else(Fault::gone)
                .and_then(|s| s.rename_window(window_id, title))
                .map(|()| Message::Ok)
        }
        Message::ResizeSplit {
            session,
            pane_id,
            share_milli,
        } if multiplex => {
            let mut state = registry.lock();
            state
                .sessions
                .get_mut(&session)
                .ok_or_else(Fault::gone)
                .and_then(|s| s.resize_split(pane_id, share_milli))
                .map(|()| Message::Ok)
        }
        Message::Attach { name, size } => match lookup_session_pane(&registry, &name) {
            Ok(entry) => {
                return tokio::select! {
                    biased;
                    _ = shutdown.changed() => Ok(()),
                    result = attach(id, size, capabilities, entry, &mut reader, &mut writer) => result,
                };
            }
            Err(fault) => Err(fault),
        },
        Message::AttachPane { pane_id, size } if multiplex => match lookup_pane(&registry, pane_id)
        {
            Ok(entry) => {
                return tokio::select! {
                    biased;
                    _ = shutdown.changed() => Ok(()),
                    result = attach(id, size, capabilities, entry, &mut reader, &mut writer) => result,
                };
            }
            Err(fault) => Err(fault),
        },
        _ => Err(Fault::new(
            ErrorCode::Invalid,
            "unexpected request for negotiated protocol capabilities",
        )),
    };
    send(&mut writer, response.unwrap_or_else(Fault::message)).await
}

fn lookup_target(registry: &Registry, target: &PaneTarget) -> Result<PaneEntry, Fault> {
    registry.lock().target(target)
}

async fn history(registry: &Registry, name: &Name, lines: u16) -> Result<String, Fault> {
    let entry = lookup_session_pane(registry, name)?;
    let (respond, reply) = oneshot::channel();
    send_command(&entry, Command::History(lines, respond)).await?;
    timeout(IO_TIMEOUT, reply)
        .await
        .map_err(|_| Fault::new(ErrorCode::Capacity, "history request timed out"))?
        .map_err(|_| Fault::gone())
}

async fn read_rows(
    registry: &Registry,
    target: &PaneTarget,
    source: RowSource,
    offset: u32,
    limit: u16,
) -> Result<Message, Fault> {
    let entry = lookup_target(registry, target)?;
    let (reply, rx) = oneshot::channel();
    send_command(
        &entry,
        Command::ReadRows {
            source,
            offset,
            limit,
            reply,
        },
    )
    .await?;
    let (total_lines, offset, rows) = timeout(IO_TIMEOUT, rx)
        .await
        .map_err(|_| Fault::new(ErrorCode::Capacity, "scrollback request timed out"))?
        .map_err(|_| Fault::gone())?;
    Ok(Message::ScrollbackSlice {
        total_lines,
        offset,
        rows,
    })
}

async fn read_scrollback_page(
    registry: &Registry,
    target: &PaneTarget,
    position: ScrollbackPosition,
    before: u16,
    limit: u16,
) -> Result<Message, Fault> {
    let entry = lookup_target(registry, target)?;
    let (reply, rx) = oneshot::channel();
    send_command(
        &entry,
        Command::ReadScrollbackPage {
            position,
            before,
            limit,
            reply,
        },
    )
    .await?;
    timeout(IO_TIMEOUT, rx)
        .await
        .map_err(|_| Fault::new(ErrorCode::Capacity, "scrollback page timed out"))?
        .map(Message::ScrollbackPage)
        .map_err(|_| Fault::gone())
}

async fn send_pane_input(registry: &Registry, pane_id: u32, input: PaneInput) -> Result<(), Fault> {
    let entry = lookup_pane(registry, pane_id)?;
    let (reply, rx) = oneshot::channel();
    send_command(&entry, Command::SendPaneInput { input, reply }).await?;
    timeout(IO_TIMEOUT, rx)
        .await
        .map_err(|_| Fault::new(ErrorCode::Capacity, "pane input request timed out"))?
        .map_err(|_| Fault::gone())?
}

async fn search_pane(
    registry: &Registry,
    target: &PaneTarget,
    query: String,
    flags: u8,
    max_matches: u16,
) -> Result<SearchOutcome, Fault> {
    let entry = lookup_target(registry, target)?;
    let (reply, rx) = oneshot::channel();
    send_command(
        &entry,
        Command::Search {
            query,
            flags,
            max_matches,
            reply,
        },
    )
    .await?;
    timeout(IO_TIMEOUT, rx)
        .await
        .map_err(|_| Fault::new(ErrorCode::Capacity, "search request timed out"))?
        .map_err(|_| Fault::gone())?
}

async fn attach(
    id: u64,
    size: Size,
    capabilities: u32,
    entry: PaneEntry,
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
                shared: capabilities & MULTI_ATTACH != 0,
                meta: capabilities & TERMINAL_META != 0,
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
        if capabilities & WORKING_DIRECTORY != 0 {
            send(writer, Message::AttachedPane(entry.pane_id)).await?;
        }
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
    let result = tokio::select! {
        biased;
        _ = async {
            if lagged.await.is_err() {
                // A normal detach or shell exit still allows queued frames to be sent.
                pending::<()>().await;
            }
        } => Ok(()),
        result = exchange => result,
    };
    // Close first, then wake an idle pane. If its queue is full, the pane
    // will already observe the closed receiver on its next turn.
    drop(display);
    let _ = entry.commands.try_send(Command::Disconnected);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn session_task_failure_releases_registry_entry_and_notifies_waiters() {
        let (stop, _) = watch::channel(false);
        let registry = Registry::new(stop, DEFAULT_SCROLLBACK_LINES as usize);
        let name = "failed".parse::<Name>().unwrap();
        let (finished, mut result) = watch::channel(None);
        {
            let mut state = registry.lock();
            let window_id = state.alloc_window_id().unwrap();
            let pane_id = state.alloc_pane_id().unwrap();
            let task = state
                .tasks
                .spawn(async { panic!("injected task failure") })
                .id();
            let (commands, _) = mpsc::channel(1);
            let (stop, _) = watch::channel(());
            state.panes.insert(
                pane_id,
                PaneEntry {
                    session: name.clone(),
                    pane_id,
                    pid: 1,
                    task,
                    commands,
                    stop,
                    finished,
                    attachments: Arc::new(AtomicU16::new(0)),
                },
            );
            state
                .sessions
                .insert(name.clone(), ServerSession::new(window_id, pane_id));
        }
        assert_eq!(registry.reap().await, Some(false));
        assert_eq!(
            *result.wait_for(Option::is_some).await.unwrap(),
            Some(false)
        );
        assert_eq!(
            lookup_session_pane(&registry, &name).err().unwrap().code,
            ErrorCode::Missing
        );
        assert_eq!(registry.reap().await, None);
    }
}
