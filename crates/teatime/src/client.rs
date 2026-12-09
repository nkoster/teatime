use std::{io, path::PathBuf, process::Stdio, time::Duration};

use teatime_protocol::{
    ANSI_DISPLAY, FrameReader, Incoming, Message, VERSION, invalid, write_frame,
};
use teatime_unix::verify_peer;
use tokio::{
    io::{AsyncRead, AsyncWrite, AsyncWriteExt},
    net::UnixStream,
    process::{Child, Command},
    time::timeout,
};

pub const IO_TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Clone, Debug)]
pub enum Target {
    Local(PathBuf),
    #[cfg(feature = "gui")]
    Ssh(String),
}

type Reader = Box<dyn AsyncRead + Unpin + Send>;
type Writer = Box<dyn AsyncWrite + Unpin + Send>;

pub struct Client {
    pub reader: FrameReader<Reader>,
    writer: Writer,
    _proxy: Option<Child>,
}

impl Client {
    pub async fn connect(target: &Target) -> io::Result<Self> {
        Self::connect_with(target, ANSI_DISPLAY).await
    }

    pub async fn connect_with(target: &Target, capabilities: u32) -> io::Result<Self> {
        let (reader, writer, proxy): (Reader, Writer, _) = match target {
            Target::Local(path) => {
                let stream = timeout(IO_TIMEOUT, UnixStream::connect(path))
                    .await?
                    .map_err(|error| {
                        io::Error::new(error.kind(), format!("{}: {error}", path.display()))
                    })?;
                verify_peer(&stream)?;
                let (reader, writer) = stream.into_split();
                (Box::new(reader), Box::new(writer), None)
            }
            #[cfg(feature = "gui")]
            Target::Ssh(host) => {
                let mut child = Command::new("ssh")
                    .args(["-T", "-o", "BatchMode=yes", "--", host, "teatime", "proxy"])
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .kill_on_drop(true)
                    .spawn()?;
                let reader = child
                    .stdout
                    .take()
                    .ok_or_else(|| io::Error::other("SSH stdout unavailable"))?;
                let writer = child
                    .stdin
                    .take()
                    .ok_or_else(|| io::Error::other("SSH stdin unavailable"))?;
                (Box::new(reader), Box::new(writer), Some(child))
            }
        };
        let mut client = Self {
            reader: FrameReader::new(reader, Incoming::Responses),
            writer,
            _proxy: proxy,
        };
        client
            .send(Message::Hello {
                min: VERSION,
                max: VERSION,
                capabilities,
            })
            .await?;
        if client.receive().await?
            != (Message::Welcome {
                version: VERSION,
                capabilities,
            })
        {
            return Err(invalid(
                "daemon did not negotiate the requested protocol capabilities",
            ));
        }
        Ok(client)
    }

    pub async fn send(&mut self, message: Message) -> io::Result<()> {
        timeout(IO_TIMEOUT, write_frame(&mut self.writer, &message)).await?
    }

    pub async fn reply(&mut self) -> io::Result<Option<Message>> {
        timeout(IO_TIMEOUT, self.reader.read()).await?
    }

    pub async fn receive(&mut self) -> io::Result<Message> {
        self.reply().await.and_then(require_response)
    }

    pub async fn request(target: &Target, message: Message) -> io::Result<Message> {
        let mut client = Self::connect(target).await?;
        client.send(message).await?;
        client.receive().await
    }
}

pub fn require_response(message: Option<Message>) -> io::Result<Message> {
    match message {
        Some(Message::Error { detail, .. }) => Err(io::Error::other(detail)),
        Some(message) => Ok(message),
        None => Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "disconnected from daemon",
        )),
    }
}

pub async fn start_local(
    path: &std::path::Path,
    state: &std::path::Path,
    auto_start: bool,
) -> io::Result<()> {
    if available(path).await? {
        return Ok(());
    }
    if !auto_start {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "local Teatime server is not running",
        ));
    }
    let logs = state.join("logs");
    crate::storage::private_dir(&logs)?;
    use std::os::unix::fs::OpenOptionsExt as _;
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(logs.join("server.log"))?;
    if !log.metadata()?.is_file() {
        return Err(invalid("server log must be a regular file"));
    }
    let mut command = Command::new(std::env::current_exe()?);
    command
        .arg("--socket")
        .arg(path)
        .arg("server")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log);
    // SAFETY: setsid is async-signal-safe and makes the daemon independent of the GUI's TTY.
    unsafe {
        command.pre_exec(|| {
            teatime_unix::cvt(libc::setsid())?;
            Ok(())
        });
    }
    // The existing per-socket lease elects one daemon when GUI launches race.
    // Tokio reaps the child opportunistically without killing it on handle drop.
    let _daemon = command.spawn()?;
    timeout(Duration::from_secs(4), async {
        while !available(path).await? {
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        Ok(())
    })
    .await
    .map_err(|_| {
        io::Error::other(format!(
            "server did not start; see {}",
            logs.join("server.log").display()
        ))
    })?
}

async fn available(path: &std::path::Path) -> io::Result<bool> {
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

pub async fn proxy(path: &std::path::Path) -> io::Result<()> {
    let stream = UnixStream::connect(path).await?;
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
