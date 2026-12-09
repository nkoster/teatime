#![deny(unsafe_op_in_unsafe_fn)]

mod tty;

use std::{
    env,
    io::{self, Write},
    path::PathBuf,
    process::ExitCode,
    time::Duration,
};

use teatime_protocol::{
    ANSI_DISPLAY, FrameReader, Incoming, MAX_INPUT, Message, Name, Size, VERSION, invalid,
    write_frame,
};
use teatime_unix::{default_socket, verify_peer};
use tokio::{
    net::{
        UnixStream,
        unix::{OwnedReadHalf, OwnedWriteHalf},
    },
    signal::unix::{Signal, SignalKind, signal},
    time::timeout,
};

use tty::Tty;

const IO_TIMEOUT: Duration = Duration::from_secs(8);
const DETACH_KEY: u8 = 0x1d;
const USAGE: &str = "Usage: teatime [--socket PATH] {new NAME|list|attach NAME|kill NAME}\n\
                     Press Ctrl-] inside an attachment to detach.";

enum Command {
    New(Name),
    List,
    Attach(Name),
    Kill(Name),
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let (path, command) = match arguments() {
        Ok(Some(request)) => request,
        Ok(None) => return ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("teatime: {error}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match run(path, command).await {
        Ok(status) => ExitCode::from(status),
        Err(error) => {
            eprintln!("teatime: {error}");
            ExitCode::FAILURE
        }
    }
}

fn arguments() -> io::Result<Option<(PathBuf, Command)>> {
    let mut args = env::args_os().skip(1);
    let mut first = args.next();
    let mut path = default_socket();
    if first.as_deref().is_some_and(|arg| arg == "--socket") {
        path = args
            .next()
            .map(PathBuf::from)
            .ok_or_else(|| invalid("--socket requires a path"))?;
        first = args.next();
    }
    let mut parse_name = || {
        args.next()
            .and_then(|name| name.into_string().ok())
            .ok_or_else(|| invalid("expected a session name"))?
            .parse()
    };
    let command = match first.as_deref().and_then(|arg| arg.to_str()) {
        Some("new") => Command::New(parse_name()?),
        Some("list") => Command::List,
        Some("attach") => Command::Attach(parse_name()?),
        Some("kill") => Command::Kill(parse_name()?),
        Some("--help" | "-h") => {
            println!("{USAGE}");
            return Ok(None);
        }
        _ => return Err(invalid("expected a command")),
    };
    if args.next().is_some() {
        return Err(invalid("unexpected arguments"));
    }
    Ok(Some((path, command)))
}

struct Client {
    reader: FrameReader<OwnedReadHalf>,
    writer: OwnedWriteHalf,
}

impl Client {
    async fn send(&mut self, message: Message) -> io::Result<()> {
        timeout(IO_TIMEOUT, write_frame(&mut self.writer, &message)).await?
    }

    async fn receive(&mut self) -> io::Result<Message> {
        timeout(IO_TIMEOUT, self.reader.read())
            .await?
            .and_then(require_response)
    }
}

fn require_response(message: Option<Message>) -> io::Result<Message> {
    match message {
        Some(Message::Error { detail, .. }) => Err(io::Error::other(detail)),
        Some(message) => Ok(message),
        None => Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "disconnected from daemon",
        )),
    }
}

async fn run(path: PathBuf, command: Command) -> io::Result<u8> {
    let stream = timeout(IO_TIMEOUT, UnixStream::connect(&path))
        .await?
        .map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", path.display())))?;
    verify_peer(&stream)?;
    let (reader, writer) = stream.into_split();
    let mut client = Client {
        reader: FrameReader::new(reader, Incoming::Responses),
        writer,
    };
    client.send(Message::hello()).await?;
    if client.receive().await?
        != (Message::Welcome {
            version: VERSION,
            capabilities: ANSI_DISPLAY,
        })
    {
        return Err(invalid("daemon did not negotiate protocol v1 ANSI display"));
    }
    let request = match command {
        Command::New(name) => Message::New(name),
        Command::List => Message::List,
        Command::Kill(name) => Message::Kill(name),
        Command::Attach(name) => return attach(client, name).await,
    };
    let listing = request == Message::List;
    client.send(request).await?;
    match client.receive().await? {
        Message::Ok if !listing => Ok(0),
        Message::Sessions(sessions) if listing => {
            let mut out = io::stdout().lock();
            for entry in sessions {
                writeln!(out, "{}\t{}", entry.name, entry.pid)?;
            }
            Ok(0)
        }
        _ => Err(invalid("unexpected daemon response")),
    }
}

struct Signals {
    resize: Signal,
    interrupt: Signal,
    terminate: Signal,
    hangup: Signal,
}

async fn attach(mut client: Client, name: Name) -> io::Result<u8> {
    let mut tty = Tty::open()?;
    let size = tty.size()?;
    let signals = Signals {
        resize: signal(SignalKind::window_change())?,
        interrupt: signal(SignalKind::interrupt())?,
        terminate: signal(SignalKind::terminate())?,
        hangup: signal(SignalKind::hangup())?,
    };
    client.send(Message::Attach { name, size }).await?;
    let Message::Snapshot {
        seq: 0,
        size: actual,
        ansi,
    } = client.receive().await?
    else {
        return Err(invalid("expected initial terminal snapshot"));
    };
    if size != actual {
        return Err(invalid("daemon attached at an unexpected terminal size"));
    }

    timeout(IO_TIMEOUT, tty.enter()).await??;
    let result = present(&mut client, &tty, size, ansi, signals).await;
    drop(client);
    let restored = timeout(Duration::from_secs(1), tty.leave()).await;
    let status = result?;
    restored??;
    Ok(status)
}

async fn present(
    client: &mut Client,
    tty: &Tty,
    mut size: Size,
    initial: String,
    mut signals: Signals,
) -> io::Result<u8> {
    timeout(IO_TIMEOUT, tty.file.write_all(initial.as_bytes())).await??;
    let mut seq = 0u64;
    let mut visible = true;
    let mut detaching = false;
    let mut buffer = [0; MAX_INPUT];
    loop {
        tokio::select! {
            _ = signals.interrupt.recv() => return Ok(130),
            _ = signals.terminate.recv() => return Ok(143),
            _ = signals.hangup.recv() => return Ok(129),
            _ = signals.resize.recv(), if !detaching => {
                let latest = tty.size()?;
                if latest != size {
                    size = latest;
                    visible = false;
                    client.send(Message::Resize(size)).await?;
                }
            }
            result = tty.file.read(&mut buffer), if !detaching => {
                let count = result?;
                let key = buffer[..count].iter().position(|byte| *byte == DETACH_KEY);
                let input = &buffer[..key.unwrap_or(count)];
                if !input.is_empty() {
                    client.send(Message::Input(input.to_vec())).await?;
                }
                if key.is_some() || count == 0 {
                    client.send(Message::Detach).await?;
                    detaching = true;
                }
            }
            message = async {
                if detaching {
                    client.receive().await
                } else {
                    client.reader.read().await.and_then(require_response)
                }
            } => match message? {
                Message::Snapshot { seq: next, size: drawn, ansi } if seq.checked_add(1) == Some(next) => {
                    seq = next;
                    visible = size == drawn;
                    if visible {
                        timeout(IO_TIMEOUT, tty.file.write_all(ansi.as_bytes())).await??;
                    }
                }
                Message::Update { seq: next, ansi } if seq.checked_add(1) == Some(next) => {
                    seq = next;
                    if visible {
                        timeout(IO_TIMEOUT, tty.file.write_all(ansi.as_bytes())).await??;
                    }
                }
                Message::Ok if detaching => return Ok(0),
                Message::Exit(status) => return Ok(u8::try_from(status).unwrap_or(1)),
                _ => return Err(invalid("unexpected display frame; reattach for a fresh snapshot")),
            }
        }
    }
}
