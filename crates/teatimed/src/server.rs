use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    future::{pending, poll_fn},
    io::{self, Read},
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
    AGENT_IO, ALTERNATE_SCREEN, ALTERNATE_SCREEN_PREFIX, ANSI_DISPLAY, AUTO_SESSION_NAME,
    DEFAULT_SCROLLBACK_LINES, EXTENDED_SGR, ErrorCode, FrameReader, HISTORY, HISTORY_STREAM,
    Incoming, KEYBOARD_MODES, MAX_PANES, MAX_SCROLLBACK_LINES, MAX_SESSIONS, MULTI_ATTACH,
    MULTIPLEX, Message, Name, PaneIdentity, PaneInput, PaneTarget, READ_ONLY, RESUME_PANE,
    SCROLLBACK, SCROLLBACK_PAGE, SCROLLBACK_WRAPS, SERVER_CONTROL, SESSION_INFO, SESSION_RENAME,
    ScrollbackPosition, ServerStatus, SessionDetail, SessionInfo, SessionLayout, Size, SplitAxis,
    TERMINAL_META, VERSION, WORKING_DIRECTORY, invalid, write_frame,
};
use tokio::{
    io::AsyncWrite,
    net::UnixStream,
    signal::unix::{SignalKind, signal},
    sync::{Notify, Semaphore, mpsc, oneshot, watch},
    task::{Id, JoinSet},
    time::{Instant, sleep, timeout, timeout_at},
};

use crate::{
    Fault, Grants,
    layout::ServerSession,
    pty::Pty,
    session::{self, Command},
    socket::{Access, Socket},
    terminal::{HistoryChunk, HistoryRequest, SearchOutcome},
};

const MAX_CONNECTIONS: usize = 64;
const MAX_RESTRICTED_CONNECTIONS: usize = 8;
const COMMAND_QUEUE: usize = 16;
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
    title: watch::Receiver<String>,
}

struct SessionEntry {
    layout: ServerSession,
    // Window IDs never repeat, even if the first window has since closed.
    generation: u32,
    created_at: Instant,
    agent_capture: bool,
    viewer: bool,
    closing: bool,
    // The spawn lock admits at most one addition at a time.
    pending: Option<watch::Receiver<Option<bool>>>,
}

impl SessionEntry {
    fn new(window_id: u32, pane_id: u32) -> Self {
        Self {
            layout: ServerSession::new(window_id, pane_id),
            generation: window_id,
            created_at: Instant::now(),
            agent_capture: false,
            viewer: false,
            closing: false,
            pending: None,
        }
    }
}

struct Sessions {
    // Consume on publication, never on first read or on a failed spawn.
    pending_captures: BTreeSet<Name>,
    pending_views: BTreeSet<Name>,
    sessions: BTreeMap<Name, SessionEntry>,
    panes: BTreeMap<u32, PaneEntry>,
    tasks: JoinSet<io::Result<ExitStatus>>,
    next_window_id: u32,
    next_pane_id: u32,
}

impl Default for Sessions {
    fn default() -> Self {
        Self {
            pending_captures: BTreeSet::new(),
            pending_views: BTreeSet::new(),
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

    fn open_session(&mut self, name: &Name) -> Result<&mut SessionEntry, Fault> {
        self.sessions
            .get_mut(name)
            .filter(|s| !s.closing)
            .ok_or_else(Fault::gone)
    }

    fn open_generation_by_id(
        &mut self,
        generation: u32,
    ) -> Result<(Name, &mut SessionEntry), Fault> {
        self.sessions
            .iter_mut()
            .find(|(_, session)| session.generation == generation && !session.closing)
            .map(|(name, session)| (name.clone(), session))
            .ok_or_else(Fault::gone)
    }

    fn alloc_auto_name(&self) -> Result<Name, Fault> {
        // Active sessions plus pending capture/viewer grants are each bounded by MAX_SESSIONS.
        for n in 1..=(MAX_SESSIONS * 3 + 1) {
            let candidate: Name = format!("shell-{n}")
                .parse()
                .map_err(|_| Fault::new(ErrorCode::System, "could not format session name"))?;
            if !self.sessions.contains_key(&candidate)
                && !self.pending_captures.contains(&candidate)
                && !self.pending_views.contains(&candidate)
            {
                return Ok(candidate);
            }
        }
        Err(Fault::new(ErrorCode::Capacity, "session limit reached"))
    }

    fn active_pane(&self, name: &Name) -> Result<PaneEntry, Fault> {
        let session = self.sessions.get(name).ok_or_else(Fault::gone)?;
        let pane_id = session.layout.active_pane_id().ok_or_else(Fault::gone)?;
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

    // Resolve the target and retain its actor under the authorization lock.
    // Unknown and inaccessible targets must have identical errors.
    fn authorized_target(&self, access: Access, target: &PaneTarget) -> Result<PaneEntry, Fault> {
        if access == Access::Owner {
            return self.target(target);
        }
        let entry = self.target(target).map_err(|_| Fault::gone())?;
        let session = self.sessions.get(&entry.session).ok_or_else(Fault::gone)?;
        let allowed = match access {
            Access::Owner => true,
            Access::Capture(_) => session.agent_capture,
            Access::Viewer(_) => session.viewer,
        };
        if !allowed || session.closing || !session.layout.contains_pane(entry.pane_id) {
            return Err(Fault::gone());
        }
        Ok(entry)
    }

    fn session_layout(&self, name: &Name) -> Result<SessionLayout, Fault> {
        let session = self.sessions.get(name).ok_or_else(Fault::gone)?;
        let meta: BTreeMap<u32, (u32, u16)> = session
            .layout
            .all_pane_ids()
            .into_iter()
            .filter_map(|id| {
                self.panes
                    .get(&id)
                    .map(|p| (id, (p.pid, p.attachments.load(Ordering::Relaxed))))
            })
            .collect();
        Ok(session.layout.to_protocol(name.clone(), &meta))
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

#[cfg(test)]
struct SpawnPause {
    started: oneshot::Sender<libc::pid_t>,
    resume: oneshot::Receiver<()>,
}

struct Registry {
    instance: [u8; 16],
    #[cfg(test)]
    pause: Mutex<Option<SpawnPause>>,
    state: Mutex<Sessions>,
    spawn: tokio::sync::Mutex<()>,
    spawned: Notify,
    started: Instant,
    connections: AtomicU16,
    stop: watch::Sender<bool>,
    scrollback_lines: usize,
}

impl Registry {
    fn new(stop: watch::Sender<bool>, scrollback_lines: usize) -> io::Result<Self> {
        let mut instance = [0; 16];
        File::open("/dev/urandom")?.read_exact(&mut instance)?;
        if instance == [0; 16] {
            return Err(io::Error::other("invalid daemon instance ID"));
        }
        Ok(Self {
            instance,
            #[cfg(test)]
            pause: Mutex::default(),
            state: Mutex::default(),
            spawn: tokio::sync::Mutex::new(()),
            spawned: Notify::new(),
            started: Instant::now(),
            connections: AtomicU16::new(0),
            stop,
            scrollback_lines: scrollback_lines.min(MAX_SCROLLBACK_LINES as usize),
        })
    }

    fn attachment(
        &self,
        access: Access,
        target: &PaneTarget,
        expected: Option<PaneIdentity>,
    ) -> Result<(PaneEntry, PaneIdentity), Fault> {
        // Pin the actor's sender under the same lock as the identity check.
        let state = self.lock();
        let entry = state.authorized_target(access, target)?;
        let session = state
            .sessions
            .get(&entry.session)
            .filter(|s| !s.closing && s.layout.contains_pane(entry.pane_id))
            .ok_or_else(Fault::gone)?;
        let identity = PaneIdentity {
            daemon: self.instance,
            session: session.generation,
            pane_id: entry.pane_id,
        };
        if expected.is_some_and(|original| original != identity) {
            return Err(Fault::new(
                ErrorCode::Missing,
                "original pane no longer exists",
            ));
        }
        Ok((entry, identity))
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
                .is_some_and(|session| session.layout.remove_pane(pane_id));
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
    serve_with_grants(path, config, Grants::default()).await
}

pub async fn serve_with_grants(
    path: &Path,
    config: ServerConfig,
    grants: Grants,
) -> io::Result<()> {
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let mut hangup = signal(SignalKind::hangup())?;
    let socket = Socket::bind(path, Access::Owner).await?;
    let (stop_tx, mut stop_rx) = watch::channel(false);
    let registry = Arc::new(Registry::new(stop_tx, config.scrollback_lines as usize)?);
    let agent = match grants.agent {
        Some(grant) => {
            let listener = Socket::bind(&grant.socket, Access::Capture(grant.uid)).await?;
            registry.lock().pending_captures = grant.sessions;
            Some(listener)
        }
        None => None,
    };
    let viewer = match grants.viewer {
        Some(grant) => {
            let listener = Socket::bind(&grant.socket, Access::Viewer(grant.uid)).await?;
            registry.lock().pending_views = grant.sessions;
            Some(listener)
        }
        None => None,
    };
    let restricted_slots = Arc::new(Semaphore::new(MAX_RESTRICTED_CONNECTIONS));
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
                tokio::select! {
                    result = socket.accept() => result,
                    result = Socket::accept_optional(agent.as_ref()) => result,
                    result = Socket::accept_optional(viewer.as_ref()) => result,
                }
            } => match result {
                Ok(None) => continue,
                Ok(Some((stream, access))) => {
                    if connections.len() >= MAX_CONNECTIONS {
                        continue;
                    }
                    let permit = match access {
                        Access::Owner => None,
                        Access::Capture(_) | Access::Viewer(_) => {
                            let Ok(permit) = restricted_slots.clone().try_acquire_owned() else { continue; };
                            Some(permit)
                        }
                    };
                    connection_id = connection_id.wrapping_add(1);
                    let id = connection_id;
                    let registry = registry.clone();
                    let stopping = shutdown.subscribe();
                    connections.spawn(async move {
                        let _permit = permit;
                        let _guard = ConnectionGuard::enter(registry.clone());
                        if let Err(error) = connection(id, stream, access, registry, stopping).await {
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
    session_name: &str,
    precheck: impl FnOnce(&mut Sessions) -> Result<Option<PaneEntry>, Fault>,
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
        let mut state = registry.lock();
        if state.panes.len() >= MAX_PANES {
            return Err(Fault::new(ErrorCode::Capacity, "pane limit reached"));
        }
        precheck(&mut state)?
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
    #[cfg(test)]
    {
        let pause = registry.pause.lock().unwrap().take();
        if let Some(pause) = pause {
            pause.started.send(pty.pid).unwrap();
            pause.resume.await.unwrap();
        }
    }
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
    pane_id: u32,
    pty: Pty,
    shutdown: watch::Receiver<bool>,
    scrollback_lines: usize,
) -> u32 {
    let pid = pty.pid as u32;
    let (commands, inbox) = mpsc::channel(COMMAND_QUEUE);
    let (finished, _) = watch::channel(None);
    let (stop, stopping) = watch::channel(());
    let (title_tx, title) = watch::channel(String::new());
    let attachments = Arc::new(AtomicU16::new(0));
    let task = state
        .tasks
        .spawn(session::run(
            pty,
            inbox,
            shutdown,
            stopping,
            attachments.clone(),
            title_tx,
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
            title,
        },
    );
    pid
}

async fn create(
    name: Name,
    source: Option<PaneTarget>,
    registry: Shared,
    mut shutdown: watch::Receiver<bool>,
) -> Result<(), Fault> {
    let (_spawn_guard, pty) = spawn_pty(&registry, &mut shutdown, &name.to_string(), |state| {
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
        let pane_id = state.alloc_pane_id()?;
        let pid = publish_pane(
            &mut state,
            &name,
            pane_id,
            pty,
            shutdown,
            registry.scrollback_lines,
        );
        let mut session = SessionEntry::new(window_id, pane_id);
        session.agent_capture = state.pending_captures.remove(&name);
        session.viewer = state.pending_views.remove(&name);
        state.sessions.insert(name.clone(), session);
        (window_id, pane_id, pid)
    };
    registry.spawned.notify_one();
    tracing::info!(session = %name, window = window_id, pane = pane_id, pid, "session created");
    Ok(())
}

async fn create_auto(
    source: Option<PaneTarget>,
    registry: Shared,
    mut shutdown: watch::Receiver<bool>,
) -> Result<Name, Fault> {
    let (_spawn_guard, pty) = spawn_pty(&registry, &mut shutdown, "auto", |state| {
        if state.sessions.len() >= MAX_SESSIONS {
            return Err(Fault::new(ErrorCode::Capacity, "session limit reached"));
        }
        let _ = state.alloc_auto_name()?;
        Ok(source.as_ref().and_then(|target| state.target(target).ok()))
    })
    .await?;

    let (name, window_id, pane_id, pid) = {
        let mut state = registry.lock();
        let name = state.alloc_auto_name()?;
        let window_id = state.alloc_window_id()?;
        let pane_id = state.alloc_pane_id()?;
        let pid = publish_pane(
            &mut state,
            &name,
            pane_id,
            pty,
            shutdown,
            registry.scrollback_lines,
        );
        let session = SessionEntry::new(window_id, pane_id);
        state.sessions.insert(name.clone(), session);
        (name, window_id, pane_id, pid)
    };
    registry.spawned.notify_one();
    tracing::info!(session = %name, window = window_id, pane = pane_id, pid, "session created");
    Ok(name)
}

fn rename_session(registry: &Registry, old: Name, new: Name) -> Result<(), Fault> {
    {
        let mut state = registry.lock();
        let session = state.open_session(&old)?;
        if session.agent_capture || session.viewer {
            return Err(Fault::new(
                ErrorCode::Invalid,
                "cannot rename a session with an active access grant",
            ));
        }
        if old == new {
            return Ok(());
        }
        if state.sessions.contains_key(&new) {
            return Err(Fault::new(ErrorCode::Exists, "session already exists"));
        }
        let entry = state.sessions.remove(&old).ok_or_else(Fault::gone)?;
        for pane_id in entry.layout.all_pane_ids() {
            if let Some(pane) = state.panes.get_mut(&pane_id) {
                pane.session = new.clone();
            }
        }
        state.sessions.insert(new.clone(), entry);
    }
    tracing::info!(old = %old, new = %new, "session renamed");
    Ok(())
}

enum Addition {
    Split { target: u32, axis: SplitAxis },
    Window { title: String },
}

impl Sessions {
    fn apply_addition(
        &mut self,
        generation: u32,
        addition: Addition,
    ) -> Result<(Name, u32, u32), Fault> {
        let pane_id = self.alloc_pane_id()?;
        let (name, session, window_id) = match addition {
            Addition::Split { target, axis } => {
                let (name, session) = self.open_generation_by_id(generation)?;
                let window_id = session.layout.apply_split(target, pane_id, axis)?;
                (name, session, window_id)
            }
            Addition::Window { title } => {
                let window_id = self.alloc_window_id()?;
                let (name, session) = self.open_generation_by_id(generation)?;
                session.layout.add_window(window_id, title, pane_id)?;
                (name, session, window_id)
            }
        };
        // Kill will now wait on the published pane's own completion.
        session.pending = None;
        Ok((name, window_id, pane_id))
    }
}

async fn add_pane(
    name: Name,
    addition: Addition,
    registry: Shared,
    mut shutdown: watch::Receiver<bool>,
) -> Result<Message, Fault> {
    let event = match addition {
        Addition::Split { .. } => "pane split created",
        Addition::Window { .. } => "window created",
    };
    // Bind even a name-only NewWindow before queueing for the spawn lock.
    let generation = registry.lock().open_session(&name)?.generation;
    let (finished, pending) = watch::channel(None);
    let spawned = spawn_pty(&registry, &mut shutdown, &name.to_string(), |state| {
        let (_, session) = state.open_generation_by_id(generation)?;
        let source = match &addition {
            Addition::Split { target, .. } => {
                session.layout.can_split(*target)?;
                *target
            }
            Addition::Window { .. } => {
                session.layout.can_add_window()?;
                session.layout.active_pane_id().ok_or_else(Fault::gone)?
            }
        };
        session.pending = Some(pending);
        Ok(state.panes.get(&source).cloned())
    })
    .await;
    let (_spawn_guard, mut pty) = match spawned {
        Ok(pair) => pair,
        Err(fault) => {
            // No child to reap.
            finished.send_replace(Some(true));
            return Err(fault);
        }
    };

    let fault = {
        let mut state = registry.lock();
        // Mutate the layout and install the pane task in one critical section.
        // On any failure we still own the PTY and must wait for its leader.
        match state.apply_addition(generation, addition) {
            Ok((current_name, window_id, pane_id)) => {
                let pid = publish_pane(
                    &mut state,
                    &current_name,
                    pane_id,
                    pty,
                    shutdown,
                    registry.scrollback_lines,
                );
                drop(state);
                registry.spawned.notify_one();
                tracing::info!(session = %current_name, window = window_id, pane = pane_id, pid, "{event}");
                return Ok(Message::PaneCreated {
                    window_id,
                    pane_id,
                    pid,
                });
            }
            Err(fault) => fault,
        }
    };
    let cleanup = pty.terminate().await;
    drop(pty);
    finished.send_replace(Some(cleanup.is_ok()));
    if let Err(error) = cleanup {
        tracing::error!(session = %name, %error, "unpublished shell cleanup failed");
        return Err(Fault::new(
            ErrorCode::System,
            "could not confirm shell reaping",
        ));
    }
    Err(fault)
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
    let (entries, pending) = {
        let mut state = registry.lock();
        let session = state.open_session(name)?;
        // Seal the layout before sampling it. No later publication can escape
        // this set, even if a pane task has stopped but has yet to be reaped.
        session.closing = true;
        let pending = session.pending.take();
        let entries = session
            .layout
            .all_pane_ids()
            .into_iter()
            .map(|id| state.panes.get(&id).cloned().ok_or_else(Fault::gone))
            .collect::<Result<Vec<_>, _>>()?;
        (entries, pending)
    };
    for entry in &entries {
        entry.stop.send_replace(());
    }
    for mut waiter in entries
        .iter()
        .map(|e| e.finished.subscribe())
        .chain(pending)
    {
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
        if !session.layout.contains_pane(pane_id) {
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

async fn list_session_details(registry: &Registry) -> Vec<SessionDetail> {
    let mut entries: Vec<SessionDetail> = {
        let state = registry.lock();
        state
            .sessions
            .iter()
            .filter_map(|(name, session)| {
                let pane_id = session.layout.active_pane_id()?;
                let active = state.panes.get(&pane_id)?;
                let pane_ids = session.layout.all_pane_ids();
                let windows = u8::try_from(session.layout.windows.len()).unwrap_or(u8::MAX);
                let panes = u8::try_from(pane_ids.len()).unwrap_or(u8::MAX);
                let attachments = pane_ids
                    .iter()
                    .filter_map(|id| state.panes.get(id))
                    .fold(0u16, |acc, pane| {
                        acc.saturating_add(pane.attachments.load(Ordering::Relaxed))
                    });
                Some(SessionDetail {
                    name: name.clone(),
                    pid: active.pid,
                    windows,
                    panes,
                    attachments,
                    age_secs: session.created_at.elapsed().as_secs(),
                    title: active.title.borrow().clone(),
                    cwd: String::new(),
                })
            })
            .collect()
    };
    let pids: Vec<u32> = entries.iter().map(|entry| entry.pid).collect();
    if let Ok(cwds) = tokio::task::spawn_blocking(move || {
        pids.into_iter()
            .map(crate::pty::working_directory_path)
            .collect::<Vec<_>>()
    })
    .await
    {
        for (entry, cwd) in entries.iter_mut().zip(cwds) {
            entry.cwd = cwd;
        }
    }
    entries
}

async fn send(writer: &mut (impl AsyncWrite + Unpin), message: Message) -> io::Result<()> {
    timeout(IO_TIMEOUT, write_frame(writer, &message)).await?
}

async fn connection(
    id: u64,
    stream: UnixStream,
    access: Access,
    registry: Shared,
    mut shutdown: watch::Receiver<bool>,
) -> io::Result<()> {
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
        | SCROLLBACK_WRAPS
        | HISTORY_STREAM
        | WORKING_DIRECTORY
        | EXTENDED_SGR
        | KEYBOARD_MODES
        | ALTERNATE_SCREEN
        | RESUME_PANE
        | READ_ONLY
        | SESSION_INFO
        | SESSION_RENAME
        | AUTO_SESSION_NAME;
    let supported = match access {
        Access::Owner => supported,
        Access::Capture(_) => ANSI_DISPLAY | AGENT_IO,
        Access::Viewer(_) => {
            ANSI_DISPLAY | RESUME_PANE | READ_ONLY | SCROLLBACK_PAGE | EXTENDED_SGR
        }
    };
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
    // Default deny before attachment, management or input dispatch. AGENT_IO
    // describes the wire format of both Capture and SendPaneInput.
    let allowed = match access {
        Access::Owner => true,
        Access::Capture(_) => matches!(request, Message::Capture { .. }),
        Access::Viewer(_) => matches!(request, Message::View(_) | Message::ResumeView(_)),
    };
    if !allowed {
        return send(
            &mut writer,
            Fault::new(ErrorCode::Invalid, "operation not permitted on this socket").message(),
        )
        .await;
    }
    let multiplex = capabilities & MULTIPLEX != 0;
    let scrollback_cap = capabilities & SCROLLBACK != 0;
    let attachment = match &request {
        Message::Attach { name, size } => {
            Some((PaneTarget::Session(name.clone()), Some(*size), None))
        }
        Message::AttachPane { pane_id, size } if multiplex => {
            Some((PaneTarget::Pane(*pane_id), Some(*size), None))
        }
        Message::ResumePane { identity, size } => Some((
            PaneTarget::Pane(identity.pane_id),
            Some(*size),
            Some(*identity),
        )),
        Message::View(target) if capabilities & READ_ONLY != 0 => {
            Some((target.clone(), None, None))
        }
        Message::ResumeView(identity) if capabilities & READ_ONLY != 0 => {
            Some((PaneTarget::Pane(identity.pane_id), None, Some(*identity)))
        }
        _ => None,
    };
    if let Some((target, size, expected)) = attachment {
        if capabilities & RESUME_PANE == 0 {
            let fault = Fault::new(
                ErrorCode::Incompatible,
                "attachments require RESUME_PANE. Upgrade the Teatime client",
            );
            return send(&mut writer, fault.message()).await;
        }
        let (entry, identity) = match registry.attachment(access, &target, expected) {
            Ok(binding) => binding,
            Err(fault) => return send(&mut writer, fault.message()).await,
        };
        return tokio::select! {
            biased;
            _ = shutdown.changed() => Ok(()),
            result = attach(id, size, capabilities, entry, identity, &mut reader, &mut writer) => result,
        };
    }
    let response = match request {
        Message::New(name) => create(name, None, registry, shutdown)
            .await
            .map(|()| Message::Ok),
        Message::NewFrom { name, source } if capabilities & WORKING_DIRECTORY != 0 => {
            create(name, Some(source), registry, shutdown)
                .await
                .map(|()| Message::Ok)
        }
        Message::NewAuto { source } if capabilities & AUTO_SESSION_NAME != 0 => {
            create_auto(source, registry, shutdown)
                .await
                .map(Message::SessionCreated)
        }
        Message::RenameSession { old, new } if capabilities & SESSION_RENAME != 0 => {
            rename_session(&registry, old, new).map(|()| Message::Ok)
        }
        Message::List => {
            let state = registry.lock();
            Ok(Message::Sessions(
                state
                    .sessions
                    .iter()
                    .filter_map(|(name, session)| {
                        let pane_id = session.layout.active_pane_id()?;
                        let pid = state.panes.get(&pane_id)?.pid;
                        Some(SessionInfo {
                            name: name.clone(),
                            pid,
                        })
                    })
                    .collect(),
            ))
        }
        Message::ListDetails if capabilities & SESSION_INFO != 0 => Ok(Message::SessionDetails(
            list_session_details(&registry).await,
        )),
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
        } if scrollback_cap => {
            let request = HistoryRequest::Recent { offset, limit };
            return tokio::select! {
                biased;
                _ = shutdown.changed() => Ok(()),
                result = send_history(&mut writer, &registry, &target, request, capabilities) => result,
            };
        }
        Message::ScrollbackPageQuery {
            target,
            position,
            before,
            limit,
        } if capabilities & SCROLLBACK_PAGE != 0 => tokio::select! {
            biased;
            _ = shutdown.changed() => return Ok(()),
            result = read_scrollback_page(&registry, &target, position, before, limit) => result.map(|mut page| {
                if capabilities & SCROLLBACK_WRAPS == 0 {
                    page.wrap_cols = None;
                }
                project_rows(&mut page.rows, capabilities);
                Message::ScrollbackPage(page)
            }),
        },
        Message::Capture {
            target,
            offset,
            limit,
            history,
        } if capabilities & AGENT_IO != 0 => tokio::select! {
            biased;
            _ = shutdown.changed() => return Ok(()),
            result = capture(&registry, access, &target, history, offset, limit) => result,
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
        } if multiplex => {
            add_pane(
                session,
                Addition::Split {
                    target: pane_id,
                    axis,
                },
                registry,
                shutdown,
            )
            .await
        }
        Message::NewWindow { session, title } if multiplex => {
            add_pane(session, Addition::Window { title }, registry, shutdown).await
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
        } if multiplex => registry
            .lock()
            .open_session(&session)
            .and_then(|s| s.layout.select_pane(window_id, pane_id))
            .map(|()| Message::Ok),
        Message::RenameWindow {
            session,
            window_id,
            title,
        } if multiplex => registry
            .lock()
            .open_session(&session)
            .and_then(|s| s.layout.rename_window(window_id, title))
            .map(|()| Message::Ok),
        Message::ResizeSplit {
            session,
            pane_id,
            share_milli,
        } if multiplex => registry
            .lock()
            .open_session(&session)
            .and_then(|s| s.layout.resize_split(pane_id, share_milli))
            .map(|()| Message::Ok),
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

async fn read_history(entry: &PaneEntry, request: HistoryRequest) -> Result<HistoryChunk, Fault> {
    let (reply, rx) = oneshot::channel();
    send_command(entry, Command::ReadHistory { request, reply }).await?;
    timeout(IO_TIMEOUT, rx)
        .await
        .map_err(|_| Fault::new(ErrorCode::Capacity, "scrollback request timed out"))?
        .map_err(|_| Fault::gone())?
        .ok_or_else(Fault::gone)
}

async fn send_history(
    writer: &mut (impl AsyncWrite + Unpin),
    registry: &Registry,
    target: &PaneTarget,
    mut request: HistoryRequest,
    capabilities: u32,
) -> io::Result<()> {
    // Keep this pane's mailbox across writes, even if the session changes
    // active panes. The PTY task never waits on the client or pins old rows.
    let entry = match lookup_target(registry, target) {
        Ok(entry) => entry,
        Err(fault) => return send(writer, fault.message()).await,
    };
    loop {
        let mut chunk = match read_history(&entry, request).await {
            Ok(chunk) => chunk,
            Err(fault) if fault.code == ErrorCode::Missing => {
                let missing = Fault::new(
                    ErrorCode::Missing,
                    "requested scrollback range is no longer available",
                );
                return send(writer, missing.message()).await;
            }
            Err(fault) => return send(writer, fault.message()).await,
        };
        project_rows(&mut chunk.rows, capabilities);
        send(
            writer,
            Message::ScrollbackSlice {
                total_lines: chunk.total,
                offset: chunk.offset,
                rows: chunk.rows,
            },
        )
        .await?;
        match chunk.next {
            Some(next) if capabilities & HISTORY_STREAM != 0 => request = next,
            _ => return Ok(()),
        }
    }
}

async fn capture(
    registry: &Registry,
    access: Access,
    target: &PaneTarget,
    history: bool,
    offset: u32,
    limit: u16,
) -> Result<Message, Fault> {
    let entry = registry.lock().authorized_target(access, target)?;
    let (reply, rx) = oneshot::channel();
    send_command(
        &entry,
        Command::Capture {
            history,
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
) -> Result<teatime_protocol::ScrollbackPage, Fault> {
    let entry = lookup_target(registry, target)?;
    pane_page(&entry, position, before, limit).await
}

async fn pane_page(
    entry: &PaneEntry,
    position: ScrollbackPosition,
    before: u16,
    limit: u16,
) -> Result<teatime_protocol::ScrollbackPage, Fault> {
    let (reply, rx) = oneshot::channel();
    send_command(
        entry,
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

// The VT formatter emits extended underline parameters as standalone SGR.
// Older parsers reject colons, including on scrollback connections.
fn legacy_underlines(ansi: &mut String) {
    if !ansi.contains("\x1b[4:") && !ansi.contains("\x1b[58:") {
        return;
    }
    let mut plain = String::with_capacity(ansi.len());
    let mut parts = ansi.split("\x1b[");
    plain.push_str(parts.next().unwrap_or_default());
    for part in parts {
        if (part.starts_with("4:") || part.starts_with("58:"))
            && let Some((_, tail)) = part.split_once('m')
        {
            if part.starts_with("4:") {
                plain.push_str("\x1b[4m");
            }
            plain.push_str(tail);
        } else {
            plain.push_str("\x1b[");
            plain.push_str(part);
        }
    }
    *ansi = plain;
}

fn project_rows(rows: &mut [String], capabilities: u32) {
    if capabilities & EXTENDED_SGR == 0 {
        rows.iter_mut().for_each(legacy_underlines);
    }
}

async fn send_display(
    writer: &mut (impl AsyncWrite + Unpin),
    mut message: Message,
    capabilities: u32,
) -> io::Result<()> {
    if capabilities & ALTERNATE_SCREEN == 0
        && let Message::Snapshot { ansi, .. } = &mut message
        && ansi.starts_with(ALTERNATE_SCREEN_PREFIX)
    {
        ansi.drain(..ALTERNATE_SCREEN_PREFIX.len());
    }
    if let Message::Snapshot { ansi, .. } | Message::Update { ansi, .. } = &mut message {
        if capabilities & KEYBOARD_MODES == 0 {
            // The VT formatter appends at most one setting of each kind.
            for suffix in [
                "\x1b[>4;0m",
                "\x1b[>4;1m",
                "\x1b[>4;2m",
                "\x1b[=0u",
                "\x1b[=1u",
            ] {
                if ansi.ends_with(suffix) {
                    ansi.truncate(ansi.len() - suffix.len());
                }
            }
        }
        if capabilities & EXTENDED_SGR == 0 {
            legacy_underlines(ansi);
        }
    }
    send(writer, message).await
}

async fn attach(
    id: u64,
    size: Option<Size>,
    capabilities: u32,
    entry: PaneEntry,
    identity: PaneIdentity,
    reader: &mut FrameReader<tokio::net::unix::OwnedReadHalf>,
    writer: &mut tokio::net::unix::OwnedWriteHalf,
) -> io::Result<()> {
    let (done, ready) = oneshot::channel();
    let (lagging, lagged) = oneshot::channel();
    let (client, mut display) = session::Attachment::channel(
        id,
        size,
        capabilities & MULTI_ATTACH != 0,
        capabilities & TERMINAL_META != 0,
        lagging,
        session::DISPLAY_QUEUE,
    )?;
    let exchange = async {
        if let Err(fault) = send_command(&entry, Command::Attach { client, done }).await {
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
        send(writer, Message::AttachedIdentity(identity)).await?;
        send_display(writer, first, capabilities).await?;
        let mut deadline = None;
        loop {
            tokio::select! {
                event = display.recv() => {
                    let Some(event) = event else { return Ok(()) };
                    let final_event = matches!(event, Message::Exit(_) | Message::Error { .. });
                    send_display(writer, event, capabilities).await?;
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
                        Some(Message::Input(bytes)) if size.is_some() => send_command(&entry, Command::Input(id, bytes)).await,
                        Some(Message::Resize(next)) if size.is_some() => send_command(&entry, Command::Resize(id, next)).await,
                        Some(Message::ScrollbackPageQuery { target: PaneTarget::Pane(id), position, before, limit })
                            if size.is_none() && id == identity.pane_id && capabilities & SCROLLBACK_PAGE != 0 => {
                                // Keep the connection's pinned mailbox, never follow a name or new ID.
                                match pane_page(&entry, position, before, limit).await {
                                    Ok(mut page) => {
                                        page.wrap_cols = None;
                                        project_rows(&mut page.rows, capabilities);
                                        send(writer, Message::ScrollbackPage(page)).await?;
                                        Ok(())
                                    }
                                    Err(fault) => Err(fault),
                                }
                            }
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
                        _ if size.is_none() => return send(writer, Fault::new(ErrorCode::Invalid, "read-only view permits only its own history and detach").message()).await,
                        _ => return send(writer, Fault::new(ErrorCode::Invalid, "expected Input, Resize or Detach").message()).await,
                    };
                    if let Err(fault) = result {
                        // Once the shell exits, deliver queued output and the Exit frame.
                        if fault.code == ErrorCode::Missing {
                            while let Some(event) = display.recv().await {
                                send_display(writer, event, capabilities).await?;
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

    fn assert_reaped(pid: libc::pid_t) {
        // SAFETY: Signal 0 checks the positive PID of our own PTY child.
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
        assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::ESRCH));
    }

    async fn assert_pending(future: impl Future) {
        tokio::select! {
            biased;
            _ = future => panic!("operation completed prematurely"),
            () = std::future::ready(()) => {}
        }
    }

    #[tokio::test]
    async fn history_continues_on_the_original_mailbox_or_fails_when_it_closes() {
        for closed in [false, true] {
            let registry = Registry::new(watch::channel(false).0, 512).unwrap();
            let name = "history".parse::<Name>().unwrap();
            let (commands, mut mailbox) = mpsc::channel(1);
            {
                let mut state = registry.lock();
                let task = state.tasks.spawn(pending()).id();
                state.panes.insert(
                    1,
                    PaneEntry {
                        session: name.clone(),
                        pane_id: 1,
                        pid: 1,
                        task,
                        commands,
                        stop: watch::channel(()).0,
                        finished: watch::channel(None).0,
                        attachments: Arc::new(AtomicU16::new(0)),
                        title: watch::channel(String::new()).1,
                    },
                );
                state.sessions.insert(name.clone(), SessionEntry::new(1, 1));
            }
            let target = PaneTarget::Session(name.clone());
            let mut writer = Vec::new();
            let request = HistoryRequest::Recent {
                offset: 0,
                limit: 2,
            };
            let stream = send_history(&mut writer, &registry, &target, request, HISTORY_STREAM);
            let pane = async {
                let Some(Command::ReadHistory { reply, .. }) = mailbox.recv().await else {
                    panic!("expected first history read");
                };
                // A fresh lookup can no longer resolve this session name.
                registry.lock().sessions.remove(&name);
                if closed {
                    mailbox.close();
                }
                assert!(
                    reply
                        .send(Some(HistoryChunk {
                            total: 2,
                            offset: 0,
                            rows: vec!["newer".into()],
                            next: Some(HistoryRequest::Remaining {
                                start: 5,
                                end: 6,
                                live: 7,
                                total: 2,
                                revision: 0,
                            }),
                        }))
                        .is_ok()
                );
                if !closed {
                    let Some(Command::ReadHistory { reply, .. }) = mailbox.recv().await else {
                        panic!("expected continuation on original pane");
                    };
                    assert!(
                        reply
                            .send(Some(HistoryChunk {
                                total: 2,
                                offset: 1,
                                rows: vec!["older".into()],
                                next: None,
                            }))
                            .is_ok()
                    );
                }
            };
            let (result, ()) = timeout(IO_TIMEOUT, async { tokio::join!(stream, pane) })
                .await
                .unwrap();
            result.unwrap();
            let mut reader = FrameReader::new(&writer[..], Incoming::Responses);
            assert!(matches!(
                reader.read().await.unwrap(),
                Some(Message::ScrollbackSlice { offset: 0, .. })
            ));
            let last = reader.read().await.unwrap().unwrap();
            if closed {
                assert!(matches!(
                    last,
                    Message::Error {
                        code: ErrorCode::Missing,
                        ..
                    }
                ));
            } else {
                assert!(
                    matches!(last, Message::ScrollbackSlice { offset: 1, rows, .. } if rows == ["older"])
                );
            }
            assert!(reader.read().await.unwrap().is_none());
        }
    }

    async fn kill_during_spawn(window: bool, reap_first: bool) {
        let (stop, shutdown) = watch::channel(false);
        let registry = Arc::new(Registry::new(stop, 0).unwrap());
        let name = "overlap".parse::<Name>().unwrap();
        create(name.clone(), None, registry.clone(), shutdown.clone())
            .await
            .unwrap();
        let original = registry.lock().active_pane(&name).unwrap();
        let other = "unrelated".parse::<Name>().unwrap();
        create(other.clone(), None, registry.clone(), shutdown.clone())
            .await
            .unwrap();
        let (started, pid) = oneshot::channel();
        let (resume, paused) = oneshot::channel();
        *registry.pause.lock().unwrap() = Some(SpawnPause {
            started,
            resume: paused,
        });
        let mut addition = std::pin::pin!(async {
            let addition = if window {
                Addition::Window {
                    title: "logs".into(),
                }
            } else {
                Addition::Split {
                    target: original.pane_id,
                    axis: SplitAxis::Horizontal,
                }
            };
            add_pane(name.clone(), addition, registry.clone(), shutdown).await
        });
        let pid = tokio::select! {
            pid = pid => pid.unwrap(),
            result = &mut addition => panic!("expected paused spawn, got {result:?}"),
        };
        let mut kill = std::pin::pin!(kill_session(&registry, &name));
        assert_pending(&mut kill).await;
        if reap_first {
            // Even removing the last visible pane cannot complete Kill yet.
            assert_eq!(registry.reap().await, Some(true));
            assert_pending(&mut kill).await;
        }
        // The global spawn lock is still held by the paused addition.
        assert!(history(&registry, &other, 1).await.is_ok());
        resume.send(()).unwrap();
        let result = addition.await;
        if !reap_first {
            // Force publication to race with an original pane still registered.
            assert_eq!(registry.reap().await, Some(true));
        }
        kill.await.unwrap();
        assert_reaped(original.pid as libc::pid_t);
        assert_reaped(pid);
        assert_eq!(result.unwrap_err().code, ErrorCode::Missing);
        assert_eq!(registry.status().session_count, 1);
        let (killed, reaped) = tokio::join!(kill_session(&registry, &other), registry.reap());
        killed.unwrap();
        assert_eq!(reaped, Some(true));
        assert_eq!(registry.status().session_count, 0);
        assert!(registry.lock().panes.is_empty());
    }

    #[tokio::test]
    async fn kill_during_split_or_new_window_reaps_unpublished_shell() {
        for window in [false, true] {
            for reap_first in [false, true] {
                timeout(IO_TIMEOUT, kill_during_spawn(window, reap_first))
                    .await
                    .unwrap();
            }
        }
    }

    #[tokio::test]
    async fn delayed_new_window_and_kill_cannot_follow_a_reused_name() {
        let (stop, shutdown) = watch::channel(false);
        let registry = Arc::new(Registry::new(stop, 0).unwrap());
        let name = "reused".parse::<Name>().unwrap();
        create(name.clone(), None, registry.clone(), shutdown.clone())
            .await
            .unwrap();
        let old = registry.lock().active_pane(&name).unwrap();

        // Queue New first, then NewWindow, while the old session still exists.
        let guard = registry.spawn.lock().await;
        let mut replacement = std::pin::pin!(create(
            name.clone(),
            None,
            registry.clone(),
            shutdown.clone()
        ));
        let mut window = std::pin::pin!(add_pane(
            name.clone(),
            Addition::Window {
                title: "late".into()
            },
            registry.clone(),
            shutdown
        ));
        assert_pending(&mut replacement).await;
        assert_pending(&mut window).await;
        let mut kill = std::pin::pin!(kill_session(&registry, &name));
        assert_pending(&mut kill).await;
        assert_eq!(
            timeout(IO_TIMEOUT, registry.reap()).await.unwrap(),
            Some(true)
        );
        assert_reaped(old.pid as libc::pid_t);
        drop(guard);

        replacement.await.unwrap();
        let fresh = registry.lock().active_pane(&name).unwrap();
        assert_ne!(fresh.pane_id, old.pane_id);
        assert_eq!(window.await.unwrap_err().code, ErrorCode::Missing);
        kill.await.unwrap();
        assert_eq!(
            registry.lock().session_layout(&name).unwrap().windows.len(),
            1
        );
        assert_eq!(registry.lock().active_pane(&name).unwrap().pid, fresh.pid);
        assert!(history(&registry, &name, 1).await.is_ok());
        fresh.stop.send_replace(());
        assert_eq!(
            timeout(IO_TIMEOUT, registry.reap()).await.unwrap(),
            Some(true)
        );
        assert_reaped(fresh.pid as libc::pid_t);
    }

    #[tokio::test]
    async fn session_task_failure_releases_registry_entry_and_notifies_waiters() {
        let (stop, _) = watch::channel(false);
        let registry = Registry::new(stop, DEFAULT_SCROLLBACK_LINES as usize).unwrap();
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
                    title: watch::channel(String::new()).1,
                },
            );
            state
                .sessions
                .insert(name.clone(), SessionEntry::new(window_id, pane_id));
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

    #[tokio::test]
    async fn rename_and_auto_name_preserve_grant_invariants() {
        let (stop, _) = watch::channel(false);
        let registry = Registry::new(stop, DEFAULT_SCROLLBACK_LINES as usize).unwrap();
        let granted: Name = "shared".parse().unwrap();
        let pending_name: Name = "shell-1".parse().unwrap();
        let plain: Name = "work".parse().unwrap();
        {
            let mut state = registry.lock();
            state.pending_captures.insert(pending_name.clone());
            // Auto-naming skips pending grant names.
            assert_eq!(state.alloc_auto_name().unwrap().to_string(), "shell-2");

            for (idx, (name, active_grant)) in [(granted.clone(), true), (plain.clone(), false)]
                .into_iter()
                .enumerate()
            {
                let id = (idx as u32) + 1;
                let task = state.tasks.spawn(pending()).id();
                state.panes.insert(
                    id,
                    PaneEntry {
                        session: name.clone(),
                        pane_id: id,
                        pid: id,
                        task,
                        commands: mpsc::channel(1).0,
                        stop: watch::channel(()).0,
                        finished: watch::channel(None).0,
                        attachments: Arc::new(AtomicU16::new(0)),
                        title: watch::channel(String::new()).1,
                    },
                );
                let mut entry = SessionEntry::new(id, id);
                entry.agent_capture = active_grant;
                state.sessions.insert(name, entry);
            }
        }

        // Active grant sessions cannot be renamed.
        assert_eq!(
            rename_session(&registry, granted.clone(), "other".parse().unwrap())
                .unwrap_err()
                .code,
            ErrorCode::Invalid
        );

        // Renaming an ungranted session into a pending-grant name never consumes the pending grant.
        rename_session(&registry, plain, pending_name.clone()).unwrap();
        {
            let state = registry.lock();
            assert!(state.pending_captures.contains(&pending_name));
            let renamed = state.sessions.get(&pending_name).unwrap();
            assert!(!renamed.agent_capture);
            assert!(!renamed.viewer);
            assert_eq!(state.panes.get(&2).unwrap().session, pending_name);
        }
    }
}
