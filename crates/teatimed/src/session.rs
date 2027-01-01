use std::{
    collections::VecDeque,
    fs::File,
    future::pending,
    io,
    process::ExitStatus,
    sync::{
        Arc,
        atomic::{AtomicU16, Ordering},
    },
    time::Duration,
};

use teatime_protocol::{
    ErrorCode, HyperlinkSpan, Message, PaneInput, ScrollbackPage, ScrollbackPosition, Size,
};
use tokio::{
    sync::{mpsc, oneshot, watch},
    time::{Instant, sleep_until},
};

use crate::{
    Fault,
    pty::{Pty, status_code},
    terminal::{HistoryChunk, HistoryRequest, SearchOutcome, Terminal},
};

pub(super) const DISPLAY_QUEUE: usize = 16;
const MAX_PENDING_INPUT: usize = 32 * 1024;
const MAX_ATTACHMENTS: usize = 8;
const PTY_CHUNK: usize = 8192;
const PTY_CLOSE_GRACE: Duration = Duration::from_millis(250);
const SYNCHRONIZED_OUTPUT_TIMEOUT: Duration = Duration::from_millis(250);

pub enum Command {
    Attach {
        client: Attachment,
        done: oneshot::Sender<Result<(), Fault>>,
    },
    Input(u64, Vec<u8>),
    Resize(u64, Size),
    Detach(u64, oneshot::Sender<()>),
    Disconnected,
    WorkingDirectory(oneshot::Sender<Option<File>>),
    History(u16, oneshot::Sender<String>),
    ReadHistory {
        request: HistoryRequest,
        reply: oneshot::Sender<Option<HistoryChunk>>,
    },
    Capture {
        history: bool,
        offset: u32,
        limit: u16,
        reply: oneshot::Sender<(u32, u32, Vec<String>)>,
    },
    ReadScrollbackPage {
        position: ScrollbackPosition,
        before: u16,
        limit: u16,
        reply: oneshot::Sender<ScrollbackPage>,
    },
    SendPaneInput {
        input: PaneInput,
        reply: oneshot::Sender<Result<(), Fault>>,
    },
    Search {
        query: String,
        flags: u8,
        max_matches: u16,
        reply: oneshot::Sender<Result<SearchOutcome, Fault>>,
    },
}

pub(super) struct Attachment {
    id: u64,
    seq: u64,
    // Viewers have no PTY geometry.
    size: Option<Size>,
    shared: bool,
    meta: bool,
    events: mpsc::Sender<Message>,
    exit: mpsc::OwnedPermit<Message>,
    lagging: oneshot::Sender<()>,
}

impl Attachment {
    pub(super) fn channel(
        id: u64,
        size: Option<Size>,
        shared: bool,
        meta: bool,
        lagging: oneshot::Sender<()>,
        display_capacity: usize,
    ) -> io::Result<(Self, mpsc::Receiver<Message>)> {
        // Reserve capacity before the first snapshot. Exit joins the FIFO only
        // when sent, after all queued display frames, without waiting on the peer.
        let (events, receiver) = mpsc::channel(display_capacity + 1);
        let exit = events
            .clone()
            .try_reserve_owned()
            .map_err(|_| io::Error::other("could not reserve attachment exit slot"))?;
        let client = Self {
            id,
            seq: 0,
            size,
            shared: size.is_none() || shared,
            meta,
            events,
            exit,
            lagging,
        };
        Ok((client, receiver))
    }

    fn enqueue(self, message: Message) -> Option<Self> {
        match self.events.try_send(message) {
            Ok(()) => Some(self),
            Err(mpsc::error::TrySendError::Full(_)) => {
                tracing::debug!(connection = self.id, "attachment display queue is full");
                let _ = self.lagging.send(());
                None
            }
            Err(mpsc::error::TrySendError::Closed(_)) => None,
        }
    }
}

struct Session {
    terminal: Terminal,
    size: Size,
    attachments: Vec<Attachment>,
    attachment_count: Arc<AtomicU16>,
    title: watch::Sender<String>,
    input: VecDeque<u8>,
}

fn resize_pty(pty: &Pty, size: Size) -> Result<(), Fault> {
    pty.resize(size).map_err(|error| {
        tracing::warn!(pid = pty.pid, %error, "PTY resize failed");
        Fault::new(ErrorCode::System, "PTY resize failed")
    })
}

impl Session {
    fn sync_count(&self) {
        let count = u16::try_from(self.attachments.len()).unwrap_or(u16::MAX);
        if self.attachment_count.load(Ordering::Relaxed) != count {
            self.attachment_count.store(count, Ordering::Relaxed);
        }
    }

    fn prune_closed(&mut self) {
        self.attachments.retain(|client| !client.events.is_closed());
    }

    fn effective_size(&self) -> Option<Size> {
        let mut iter = self.attachments.iter().filter_map(|client| client.size);
        let first = iter.next()?;
        let mut rows = first.rows().get();
        let mut cols = first.cols().get();
        for client in iter {
            rows = rows.min(client.rows().get());
            cols = cols.min(client.cols().get());
        }
        Size::new(rows, cols).ok()
    }

    fn owns(&self, id: u64) -> bool {
        self.attachments
            .iter()
            .any(|client| client.id == id && client.size.is_some())
    }

    fn send_pane_input(&mut self, input: PaneInput) -> Result<(), Fault> {
        self.prune_closed();
        if self.attachments.iter().any(|client| !client.shared) {
            return Err(Fault::new(
                ErrorCode::Attached,
                "pane has an exclusive attachment",
            ));
        }
        let key_bytes;
        let (prefix, bytes, suffix): (&[u8], &[u8], &[u8]) = match &input {
            PaneInput::Key(key) => {
                key_bytes = self
                    .terminal
                    .pane_key(key)
                    .ok_or_else(|| Fault::new(ErrorCode::Invalid, "unknown pane key"))?;
                (b"", &key_bytes, b"")
            }
            PaneInput::Text(text) if self.terminal.bracketed_paste() => {
                (b"\x1b[200~", text.as_bytes(), b"\x1b[201~")
            }
            PaneInput::Text(text) => (b"", text.as_bytes(), b""),
        };
        if self.input.len() + prefix.len() + bytes.len() + suffix.len() > MAX_PENDING_INPUT {
            return Err(Fault::new(ErrorCode::Capacity, "PTY input queue is full"));
        }
        self.input
            .extend(prefix.iter().chain(bytes).chain(suffix).copied());
        Ok(())
    }

    fn attach(&mut self, client: Attachment, pty: &Pty) -> Result<(), Fault> {
        self.prune_closed();
        let writers = self.attachments.iter().filter(|c| c.size.is_some()).count();
        let viewers = self.attachments.len() - writers;
        if (!client.shared && writers != 0) || self.attachments.iter().any(|c| !c.shared) {
            return Err(Fault::new(
                ErrorCode::Attached,
                "session already has an attachment",
            ));
        }
        let count = if client.size.is_some() {
            writers
        } else {
            viewers
        };
        if count >= MAX_ATTACHMENTS {
            return Err(Fault::new(
                ErrorCode::Capacity,
                "session attachment limit reached",
            ));
        }
        let target_size = match (client.size, self.effective_size()) {
            (None, _) => self.size,
            (Some(size), None) => size,
            (Some(size), Some(current)) => Size::new(
                current.rows().get().min(size.rows().get()),
                current.cols().get().min(size.cols().get()),
            )
            .unwrap_or(size),
        };
        let resized = self.resize(target_size, |size| resize_pty(pty, size))?;
        // An observer cannot prevent the owner from acquiring exclusive access.
        if !client.shared && viewers > 0 {
            self.disconnect_all(Fault::new(
                ErrorCode::Attached,
                "owner attached exclusively",
            ));
        }
        let snapshot = self.terminal.snapshot();
        if resized && !self.attachments.is_empty() {
            self.display(true, snapshot.clone());
        }
        let first = Message::Snapshot {
            seq: 0,
            size: target_size,
            ansi: snapshot,
        };
        client
            .events
            .try_send(first)
            .map_err(|_| Fault::new(ErrorCode::System, "attachment closed"))?;
        if client.meta {
            let (title, hyperlinks) = self.terminal.meta();
            if !title.is_empty() || !hyperlinks.is_empty() {
                let _ = client
                    .events
                    .try_send(Message::TerminalMeta { title, hyperlinks });
            }
        }
        self.attachments.push(client);
        Ok(())
    }

    fn reconcile_size(&mut self, mut resize_pty: impl FnMut(Size) -> Result<(), Fault>) {
        // A resize can evict another client through metadata or the replacement
        // snapshot. Finish each broadcast before computing the next minimum.
        loop {
            self.prune_closed();
            let Some(size) = self.effective_size() else {
                break;
            };
            match self.resize(size, &mut resize_pty) {
                Ok(true) => self.display(true, self.terminal.snapshot()),
                Ok(false) => break,
                Err(fault) => {
                    self.disconnect_all(fault);
                    return;
                }
            }
        }
        self.sync_count();
    }

    fn display(&mut self, full: bool, ansi: String) {
        let mut kept = Vec::with_capacity(self.attachments.len());
        for mut client in std::mem::take(&mut self.attachments) {
            let Some(seq) = client.seq.checked_add(1) else {
                let _ = client.events.try_send(
                    Fault::new(ErrorCode::System, "display sequence exhausted").message(),
                );
                continue;
            };
            client.seq = seq;
            let message = if full {
                Message::Snapshot {
                    seq,
                    size: self.size,
                    ansi: ansi.clone(),
                }
            } else {
                Message::Update {
                    seq,
                    ansi: ansi.clone(),
                }
            };
            kept.extend(client.enqueue(message));
        }
        self.attachments = kept;
    }

    fn resize(
        &mut self,
        size: Size,
        resize_pty: impl FnOnce(Size) -> Result<(), Fault>,
    ) -> Result<bool, Fault> {
        if size == self.size {
            return Ok(false);
        }
        resize_pty(size)?;
        self.terminal.resize(size);
        self.size = size;
        self.display_terminal_meta();
        Ok(true)
    }

    fn broadcast_meta(&mut self, title: String, hyperlinks: Vec<HyperlinkSpan>) {
        let mut kept = Vec::with_capacity(self.attachments.len());
        for client in std::mem::take(&mut self.attachments) {
            if client.meta {
                kept.extend(client.enqueue(Message::TerminalMeta {
                    title: title.clone(),
                    hyperlinks: hyperlinks.clone(),
                }));
            } else {
                kept.push(client);
            }
        }
        self.attachments = kept;
    }

    fn output(&mut self, bytes: &[u8]) -> bool {
        let attached = !self.attachments.is_empty();
        let emitted = if let Some((full, ansi)) = self.terminal.advance(bytes, attached) {
            self.display(full, ansi);
            true
        } else {
            false
        };
        self.display_terminal_meta();
        let replies = self.terminal.replies();
        if self.input.len() + replies.len() <= MAX_PENDING_INPUT {
            self.input.extend(replies.bytes());
        }
        emitted
    }

    fn display_terminal_meta(&mut self) {
        if let Some((title, hyperlinks)) = self.terminal.take_meta_if_dirty() {
            if *self.title.borrow() != title {
                self.title.send_replace(title.clone());
            }
            self.broadcast_meta(title, hyperlinks);
        }
    }

    fn flush_synchronized_output(&mut self) {
        let attached = !self.attachments.is_empty();
        if let Some((full, ansi)) = self.terminal.flush_synchronized_output(attached) {
            self.display(full, ansi);
        }
        self.display_terminal_meta();
    }

    fn disconnect_client(&mut self, id: u64, fault: Fault) {
        if let Some(index) = self.attachments.iter().position(|client| client.id == id) {
            let client = self.attachments.swap_remove(index);
            let _ = client.events.try_send(fault.message());
        }
    }

    fn disconnect_all(&mut self, fault: Fault) {
        for client in std::mem::take(&mut self.attachments) {
            let _ = client
                .events
                .try_send(Fault::new(fault.code, fault.detail).message());
        }
        self.sync_count();
    }

    fn broadcast_exit(&mut self, status: i32) {
        for client in std::mem::take(&mut self.attachments) {
            client.exit.send(Message::Exit(status));
        }
        self.sync_count();
    }
}

pub async fn run(
    mut pty: Pty,
    mut commands: mpsc::Receiver<Command>,
    mut shutdown: watch::Receiver<bool>,
    mut stop: watch::Receiver<()>,
    attachment_count: Arc<AtomicU16>,
    title: watch::Sender<String>,
    scrollback_lines: usize,
) -> io::Result<ExitStatus> {
    let mut session = Session {
        terminal: Terminal::with_scrollback(Size::DEFAULT, scrollback_lines),
        size: Size::DEFAULT,
        attachments: Vec::new(),
        attachment_count,
        title,
        input: VecDeque::new(),
    };
    let mut buffer = [0; PTY_CHUNK];
    let mut readable = true;
    let mut closing = None;

    let outcome = loop {
        if *shutdown.borrow() {
            break Ok(None);
        }
        let mut emitted = false;
        tokio::select! {
            _ = shutdown.changed() => break Ok(None),
            _ = stop.changed() => break Ok(None),
            result = pty.child.wait() => break result.map(Some),
            _ = async {
                match closing {
                    Some(deadline) => sleep_until(deadline).await,
                    None => pending().await,
                }
            } => break Err(io::Error::new(io::ErrorKind::BrokenPipe, "PTY closed before shell exit")),
            _ = async {
                match session.terminal.synchronized_output_started() {
                    Some(started) => sleep_until(Instant::from_std(started) + SYNCHRONIZED_OUTPUT_TIMEOUT).await,
                    None => pending().await,
                }
            } => session.flush_synchronized_output(),
            result = pty.master.read(&mut buffer), if readable => match result {
                Ok(0) => {
                    readable = false;
                    closing.get_or_insert_with(|| Instant::now() + PTY_CLOSE_GRACE);
                    session.input.clear();
                }
                Ok(count) => {
                    emitted = session.output(&buffer[..count]);
                }
                Err(error) => break Err(error),
            },
            result = pty.master.write(session.input.as_slices().0), if closing.is_none() && !session.input.is_empty() => {
                match result {
                    Ok(0) => {
                        closing = Some(Instant::now() + PTY_CLOSE_GRACE);
                        session.input.clear();
                    }
                    Ok(count) => { session.input.drain(..count); }
                    Err(error) => break Err(error),
                }
            }
            command = commands.recv() => match command {
                Some(Command::Attach { client, done }) => {
                    if !done.is_closed() {
                        let result = if closing.is_some() {
                            Err(Fault::new(ErrorCode::System, "PTY is closing"))
                        } else {
                            session.attach(client, &pty)
                        };
                        session.reconcile_size(|size| resize_pty(&pty, size));
                        let _ = done.send(result);
                        continue;
                    }
                }
                Some(Command::Input(id, bytes)) if closing.is_none() && session.owns(id) => {
                    if session.input.len() + bytes.len() <= MAX_PENDING_INPUT {
                        session.input.extend(bytes);
                    } else {
                        session.disconnect_client(
                            id,
                            Fault::new(ErrorCode::Capacity, "PTY input queue is full"),
                        );
                    }
                }
                Some(Command::Resize(id, size)) if closing.is_none() => {
                    if let Some(client) = session.attachments.iter_mut().find(|c| c.id == id && c.size.is_some()) {
                        client.size = Some(size);
                    }
                }
                Some(Command::Detach(id, done)) => {
                    session.attachments.retain(|client| client.id != id);
                    session.reconcile_size(|size| resize_pty(&pty, size));
                    let _ = done.send(());
                    continue;
                }
                Some(Command::Disconnected) => {}
                Some(Command::WorkingDirectory(reply)) => {
                    if closing.is_none() && !reply.is_closed() {
                        let _ = reply.send(pty.working_directory());
                    }
                }
                Some(Command::History(lines, reply)) => {
                    if !reply.is_closed() {
                        let _ = reply.send(session.terminal.history(lines));
                    }
                }
                Some(Command::ReadHistory { request, reply }) => {
                    if !reply.is_closed() {
                        let _ = reply.send(session.terminal.read_history(request));
                    }
                }
                Some(Command::Capture { history, offset, limit, reply }) => {
                    if !reply.is_closed() {
                        let _ = reply.send(session.terminal.capture(offset, limit, history));
                    }
                }
                Some(Command::ReadScrollbackPage { position, before, limit, reply }) => {
                    if !reply.is_closed() {
                        let _ = reply.send(session.terminal.scrollback_page(position, before, limit));
                    }
                }
                Some(Command::SendPaneInput { input, reply }) => {
                    if !reply.is_closed() {
                        let result = if closing.is_some() {
                            Err(Fault::new(ErrorCode::System, "PTY is closing"))
                        } else {
                            session.send_pane_input(input)
                        };
                        let _ = reply.send(result);
                    }
                }
                Some(Command::Search {
                    query,
                    flags,
                    max_matches,
                    reply,
                }) => {
                    if !reply.is_closed() {
                        let result = session
                            .terminal
                            .search(&query, flags, max_matches)
                            .map_err(|detail| Fault::new(ErrorCode::Invalid, detail));
                        let _ = reply.send(result);
                    }
                }
                None => break Ok(None),
                Some(Command::Input(..) | Command::Resize(..)) => {}
            }
        }
        // A full command queue can coalesce disconnect notifications. Check
        // closed receivers even on turns that did not produce any output.
        session.reconcile_size(|size| resize_pty(&pty, size));
        if emitted {
            // Let runnable connection tasks flush frames without blocking on slow peers.
            tokio::task::yield_now().await;
        }
    };

    let status = match outcome {
        Ok(Some(status)) => {
            // A descendant may keep the slave open. Drain buffered output only.
            let mut final_output = false;
            for _ in 0..16 {
                match pty.master.try_read(&mut buffer) {
                    Ok(count) if count > 0 => {
                        session.terminal.advance(&buffer[..count], false);
                        final_output = true;
                    }
                    _ => break,
                }
            }
            if (final_output || session.terminal.synchronized_output_started().is_some())
                && !session.attachments.is_empty()
            {
                session.terminal.flush_synchronized_output(false);
                session.display(true, session.terminal.snapshot());
                session.display_terminal_meta();
            }
            status
        }
        Ok(None) => pty.terminate().await?,
        Err(error) => {
            session.disconnect_all(Fault::new(ErrorCode::System, "PTY or shell I/O failed"));
            pty.terminate().await?;
            return Err(error);
        }
    };
    session.broadcast_exit(status_code(status));
    Ok(status)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn subscriber(id: u64, size: Size, capacity: usize) -> (Attachment, mpsc::Receiver<Message>) {
        let (lagging, _) = oneshot::channel();
        Attachment::channel(id, Some(size), true, true, lagging, capacity).unwrap()
    }

    #[test]
    fn exit_follows_the_snapshot_that_fills_the_display_queue() {
        let size = Size::DEFAULT;
        let (lagging, mut lagged) = oneshot::channel();
        let (client, mut reader) =
            Attachment::channel(1, Some(size), true, true, lagging, DISPLAY_QUEUE).unwrap();
        let mut session = Session {
            terminal: Terminal::with_scrollback(size, 0),
            size,
            attachments: vec![client],
            attachment_count: Arc::new(AtomicU16::new(1)),
            title: watch::channel(String::new()).0,
            input: VecDeque::new(),
        };

        for _ in 1..DISPLAY_QUEUE {
            session.display(false, "x".into());
        }
        session.display(true, session.terminal.snapshot());
        assert_eq!(reader.capacity(), 0);
        session.broadcast_exit(42);

        // An eviction signal would cancel the socket writer before it drains.
        assert_eq!(lagged.try_recv(), Err(oneshot::error::TryRecvError::Closed));
        let last = DISPLAY_QUEUE as u64;
        for expected in 1..last {
            assert!(matches!(
                reader.try_recv(),
                Ok(Message::Update { seq, .. }) if seq == expected
            ));
        }
        assert!(matches!(
            reader.try_recv(),
            Ok(Message::Snapshot { seq, .. }) if seq == last
        ));
        assert_eq!(reader.try_recv(), Ok(Message::Exit(42)));
        assert_eq!(
            reader.try_recv(),
            Err(mpsc::error::TryRecvError::Disconnected)
        );
        assert_eq!(session.attachment_count.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn metadata_eviction_and_snapshot_eviction_settle_in_one_turn() {
        let small = Size::new(20, 70).unwrap();
        let medium = Size::new(25, 80).unwrap();
        let large = Size::new(30, 90).unwrap();
        let (closed, gone) = subscriber(1, small, 2);
        let (slow, _slow_reader) = subscriber(2, small, 1);
        let (next, _next_reader) = subscriber(3, medium, 2);
        let (healthy, mut reader) = subscriber(4, large, 4);
        let mut session = Session {
            terminal: Terminal::with_scrollback(small, 0),
            size: small,
            attachments: vec![closed, slow, next, healthy],
            attachment_count: Arc::new(AtomicU16::new(4)),
            title: watch::channel(String::new()).0,
            input: VecDeque::new(),
        };

        // Fill the slow queue, then evict its client with a metadata-only change.
        assert!(session.output(b"x"));
        assert!(!session.output(b"\x1b]2;title\x07"));
        assert!(!session.owns(2));
        assert!(session.owns(1));
        // The command queue can be full when this receiver closes.
        drop(gone);
        let mut sizes = Vec::new();
        session.reconcile_size(|size| {
            sizes.push(size);
            Ok(())
        });

        assert_eq!(sizes, [medium, large]);
        assert_eq!(session.attachment_count.load(Ordering::Relaxed), 1);
        assert!(session.owns(4));
        assert!(matches!(
            reader.try_recv(),
            Ok(Message::Update { seq: 1, .. })
        ));
        assert!(matches!(
            reader.try_recv(),
            Ok(Message::TerminalMeta { .. })
        ));
        for (seq, expected) in [(2, medium), (3, large)] {
            assert!(matches!(
                reader.try_recv(),
                Ok(Message::Snapshot { seq: actual, size, .. }) if seq == actual && size == expected
            ));
        }
    }
}
