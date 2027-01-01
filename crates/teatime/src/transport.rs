use std::{io, path::Path, process::Stdio, time::Duration};

use teatime_protocol::invalid;
use teatime_unix::verify_peer;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::UnixStream,
    process::{Child, Command},
    task::JoinHandle,
    time::timeout,
};

pub type Reader = Box<dyn AsyncRead + Unpin + Send>;
pub type Writer = Box<dyn AsyncWrite + Unpin + Send>;
const MAX_TOOL_OUTPUT: usize = 2 * 1024 * 1024;
const MAX_STDERR: usize = 4096;

// Use the managed installation before the remote login shell's PATH.
pub const PROXY: &str = r#"if [ -x "$HOME/.local/bin/teatime" ]; then exec "$HOME/.local/bin/teatime" proxy; else exec teatime proxy; fi"#;

pub struct Channel {
    pub reader: Reader,
    pub writer: Writer,
    pub child: Option<Child>,
    pub stderr: Option<JoinHandle<String>>,
}

pub trait Transport {
    async fn open(&self, io_timeout: Duration) -> io::Result<Channel>;
}

impl Transport for Path {
    async fn open(&self, io_timeout: Duration) -> io::Result<Channel> {
        let stream = timeout(io_timeout, UnixStream::connect(self))
            .await?
            .map_err(|error| {
                io::Error::new(error.kind(), format!("{}: {error}", self.display()))
            })?;
        verify_peer(&stream)?;
        Ok(Channel::local(stream))
    }
}

impl Channel {
    pub fn local(stream: UnixStream) -> Self {
        let (reader, writer) = stream.into_split();
        Self {
            reader: Box::new(reader),
            writer: Box::new(writer),
            child: None,
            stderr: None,
        }
    }
}

pub struct Ssh<'a> {
    pub host: &'a str,
    pub tailscale: bool,
}

impl Ssh<'_> {
    fn command(&self, remote: &str, io_timeout: Duration) -> io::Result<Command> {
        if !crate::config::valid_host(self.host) {
            return Err(invalid("invalid SSH destination"));
        }
        let mut command = if self.tailscale {
            let mut command = Command::new("tailscale");
            // tailscale ssh supplies the tailnet-advertised host keys and strict checking.
            // Ignore local SSH configuration and disable alternate trust/auth paths.
            command.args([
                "ssh",
                self.host,
                "-F",
                "/dev/null",
                "-o",
                "GlobalKnownHostsFile=/dev/null",
                "-o",
                "PubkeyAuthentication=no",
                "-o",
                "HostbasedAuthentication=no",
                "-o",
                "PasswordAuthentication=no",
                "-o",
                "KbdInteractiveAuthentication=no",
                "-o",
                "GSSAPIAuthentication=no",
            ]);
            command
        } else {
            Command::new("ssh")
        };
        let connect_timeout = format!("ConnectTimeout={}", io_timeout.as_secs().max(1));
        command.args([
            // Override ForwardAgent while keeping the local agent available for login.
            "-a",
            "-T",
            "-o",
            "BatchMode=yes",
            "-o",
            "StrictHostKeyChecking=yes",
            "-o",
            &connect_timeout,
            "-o",
            "ServerAliveInterval=5",
            "-o",
            "ServerAliveCountMax=2",
            "-o",
            "ControlPath=none",
            "--",
        ]);
        if !self.tailscale {
            command.arg(self.host);
        }
        command.arg(remote).kill_on_drop(true);
        Ok(command)
    }

    pub async fn run(
        &self,
        remote: &str,
        input: Option<&mut (dyn AsyncRead + Unpin + Send)>,
        io_timeout: Duration,
    ) -> io::Result<String> {
        captured(self.command(remote, io_timeout)?, input, io_timeout).await
    }
}

impl Transport for Ssh<'_> {
    async fn open(&self, io_timeout: Duration) -> io::Result<Channel> {
        let mut child = self
            .command(PROXY, io_timeout)?
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let reader = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("SSH stdout unavailable"))?;
        let writer = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("SSH stdin unavailable"))?;
        let stderr = child
            .stderr
            .take()
            .map(|stream| tokio::spawn(diagnostics(stream)));
        Ok(Channel {
            reader: Box::new(reader),
            writer: Box::new(writer),
            child: Some(child),
            stderr,
        })
    }
}

pub async fn captured(
    mut command: Command,
    input: Option<&mut (dyn AsyncRead + Unpin + Send)>,
    io_timeout: Duration,
) -> io::Result<String> {
    let mut child = command
        .kill_on_drop(true)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("tool stdout unavailable"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| io::Error::other("tool stderr unavailable"))?;
    let mut stdin = child.stdin.take();
    let result = timeout(io_timeout, async {
        let write = async {
            if let (Some(mut writer), Some(input)) = (stdin.take(), input) {
                tokio::io::copy(input, &mut writer).await?;
                writer.shutdown().await?;
            }
            Ok::<_, io::Error>(())
        };
        let read = async {
            let mut bytes = Vec::new();
            stdout
                .take(MAX_TOOL_OUTPUT as u64 + 1)
                .read_to_end(&mut bytes)
                .await?;
            if bytes.len() > MAX_TOOL_OUTPUT {
                return Err(invalid("tool output exceeded 2 MiB"));
            }
            String::from_utf8(bytes).map_err(|_| invalid("tool output was not UTF-8"))
        };
        let (output, detail, written, status) =
            tokio::join!(read, diagnostics(stderr), write, child.wait());
        let status = status?;
        if !status.success() {
            return Err(io::Error::other(format!(
                "remote tool exited with {status} {}",
                detail.trim()
            )));
        }
        written?;
        output
    })
    .await;
    result?
}

async fn diagnostics(mut stderr: impl AsyncRead + Unpin) -> String {
    let mut kept = Vec::new();
    let mut scratch = [0; 512];
    while let Ok(count @ 1..) = stderr.read(&mut scratch).await {
        let remaining = MAX_STDERR.saturating_sub(kept.len());
        kept.extend_from_slice(&scratch[..count.min(remaining)]);
    }
    safe_diagnostic(&String::from_utf8_lossy(&kept))
}

// Tool diagnostics can be relayed by an untrusted SSH endpoint.
pub(crate) fn safe_diagnostic(text: &str) -> String {
    text.chars()
        .filter(|ch| !ch.is_control() || matches!(ch, '\n' | '\t'))
        .collect()
}
