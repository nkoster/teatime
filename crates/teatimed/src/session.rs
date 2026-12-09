use std::{collections::VecDeque, future::pending, io, process::ExitStatus, time::Duration};

use teatime_protocol::{ErrorCode, Message, Size};
use tokio::{
    sync::{mpsc, oneshot, watch},
    time::{Instant, sleep_until},
};

use crate::{
    Fault,
    pty::{Pty, status_code},
    terminal::Terminal,
};

const MAX_PENDING_INPUT: usize = 32 * 1024;
const PTY_CHUNK: usize = 8192;
const PTY_CLOSE_GRACE: Duration = Duration::from_millis(250);

pub enum Command {
    Attach {
        id: u64,
        size: Size,
        events: mpsc::Sender<Message>,
        done: oneshot::Sender<Result<(), Fault>>,
        lagging: oneshot::Sender<()>,
    },
    Input(u64, Vec<u8>),
    Resize(u64, Size),
    Detach(u64, oneshot::Sender<()>),
    History(u16, oneshot::Sender<String>),
}

struct Attachment {
    id: u64,
    seq: u64,
    events: mpsc::Sender<Message>,
    lagging: oneshot::Sender<()>,
}

struct Session {
    terminal: Terminal,
    size: Size,
    attachment: Option<Attachment>,
    input: VecDeque<u8>,
}

impl Session {
    fn attach(&mut self, size: Size, client: Attachment, pty: &Pty) -> Result<(), Fault> {
        if self.attached() {
            return Err(Fault::new(
                ErrorCode::Attached,
                "session already has an attachment",
            ));
        }
        self.resize(size, pty)?;
        let first = Message::Snapshot {
            seq: 0,
            size,
            ansi: self.terminal.snapshot(),
        };
        client
            .events
            .try_send(first)
            .map_err(|_| Fault::new(ErrorCode::System, "attachment closed"))?;
        self.attachment = Some(client);
        Ok(())
    }

    fn attached(&mut self) -> bool {
        if self
            .attachment
            .as_ref()
            .is_some_and(|client| client.events.is_closed())
        {
            self.attachment = None;
        }
        self.attachment.is_some()
    }

    fn owns(&self, id: u64) -> bool {
        self.attachment
            .as_ref()
            .is_some_and(|client| client.id == id)
    }

    fn send(&mut self, message: Message) {
        if let Some(client) = &self.attachment
            && let Err(error) = client.events.try_send(message)
            && let Some(client) = self.attachment.take()
            && matches!(error, mpsc::error::TrySendError::Full(_))
        {
            tracing::debug!(connection = client.id, "attachment display queue is full");
            let _ = client.lagging.send(());
        }
    }

    fn display(&mut self, full: bool, ansi: String) {
        if let Some(client) = &mut self.attachment {
            let Some(seq) = client.seq.checked_add(1) else {
                self.disconnect(Fault::new(ErrorCode::System, "display sequence exhausted"));
                return;
            };
            client.seq = seq;
            let message = if full {
                Message::Snapshot {
                    seq,
                    size: self.size,
                    ansi,
                }
            } else {
                Message::Update { seq, ansi }
            };
            self.send(message);
        }
    }

    fn resize(&mut self, size: Size, pty: &Pty) -> Result<bool, Fault> {
        if size == self.size {
            return Ok(false);
        }
        pty.resize(size).map_err(|error| {
            tracing::warn!(pid = pty.pid, %error, "PTY resize failed");
            Fault::new(ErrorCode::System, "PTY resize failed")
        })?;
        self.terminal.resize(size);
        self.size = size;
        Ok(true)
    }

    fn output(&mut self, bytes: &[u8]) {
        let attached = self.attached();
        if let Some((full, ansi)) = self.terminal.advance(bytes, attached) {
            self.display(full, ansi);
        }
        let replies = self.terminal.replies();
        if self.input.len() + replies.len() <= MAX_PENDING_INPUT {
            self.input.extend(replies.bytes());
        }
    }

    fn disconnect(&mut self, fault: Fault) {
        self.send(fault.message());
        self.attachment = None;
    }
}

pub async fn run(
    mut pty: Pty,
    mut commands: mpsc::Receiver<Command>,
    mut shutdown: watch::Receiver<bool>,
    mut stop: watch::Receiver<()>,
) -> io::Result<ExitStatus> {
    let mut session = Session {
        terminal: Terminal::new(Size::DEFAULT),
        size: Size::DEFAULT,
        attachment: None,
        input: VecDeque::new(),
    };
    let mut buffer = [0; PTY_CHUNK];
    let mut readable = true;
    let mut closing = None;

    let outcome = loop {
        if *shutdown.borrow() {
            break Ok(None);
        }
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
            result = pty.master.read(&mut buffer), if readable => match result {
                Ok(0) => {
                    readable = false;
                    closing.get_or_insert_with(|| Instant::now() + PTY_CLOSE_GRACE);
                    session.input.clear();
                }
                Ok(count) => session.output(&buffer[..count]),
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
                Some(Command::Attach { id, size, events, done, lagging }) => {
                    if !done.is_closed() {
                        let result = if closing.is_some() {
                            Err(Fault::new(ErrorCode::System, "PTY is closing"))
                        } else {
                            session.attach(size, Attachment { id, seq: 0, events, lagging }, &pty)
                        };
                        let _ = done.send(result);
                    }
                }
                Some(Command::Input(id, bytes)) if closing.is_none() && session.owns(id) => {
                    if session.input.len() + bytes.len() <= MAX_PENDING_INPUT {
                        session.input.extend(bytes);
                    } else {
                        session.disconnect(Fault::new(ErrorCode::Capacity, "PTY input queue is full"));
                    }
                }
                Some(Command::Resize(id, size)) if closing.is_none() && session.owns(id) => {
                    match session.resize(size, &pty) {
                        Ok(true) => session.display(true, session.terminal.snapshot()),
                        Ok(false) => {}
                        Err(fault) => session.disconnect(fault),
                    }
                }
                Some(Command::Detach(id, done)) => {
                    if session.owns(id) {
                        session.attachment = None;
                    }
                    let _ = done.send(());
                }
                Some(Command::History(lines, reply)) => {
                    if !reply.is_closed() {
                        let _ = reply.send(session.terminal.history(lines));
                    }
                }
                None => break Ok(None),
                Some(Command::Input(..) | Command::Resize(..)) => {}
            }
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
            if final_output && session.attached() {
                session.display(true, session.terminal.snapshot());
            }
            status
        }
        Ok(None) => pty.terminate().await?,
        Err(error) => {
            session.disconnect(Fault::new(ErrorCode::System, "PTY or shell I/O failed"));
            pty.terminate().await?;
            return Err(error);
        }
    };
    session.send(Message::Exit(status_code(status)));
    Ok(status)
}
