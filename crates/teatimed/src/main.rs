use std::{env, io, os::fd::AsFd, path::PathBuf, process::ExitCode};

use teatime_protocol::{DEFAULT_SCROLLBACK_LINES, MAX_SCROLLBACK_LINES, VERSION};
use teatime_unix::{default_socket, is_terminal};

const USAGE: &str =
    "Usage: teatimed [--foreground] [--socket PATH] [--scrollback LINES] [--agent-capture SPEC] [--viewer SPEC] [--color auto|always|never] [-v|--verbose]

Options:
  --foreground              Run the daemon in the foreground (default)
  --socket PATH             Unix socket path
  --scrollback LINES        Retained scrollback lines per pane (0–50000, default: 10000)
  --agent-capture SPEC      Allow capture only for UID:SESSION[,SESSION...]:/absolute/socket
  --viewer SPEC             Allow live viewing for UID:SESSION[,SESSION...]:/absolute/socket
  --color WHEN              Colorize logs: auto, always, never (default: auto)
  -v, --verbose             Increase diagnostic verbosity (repeatable)
  --version                 Print the Teatime and wire protocol versions
  -h, --help                Show this help";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Color {
    Auto,
    Always,
    Never,
}

impl Color {
    fn parse(value: &str) -> io::Result<Self> {
        match value {
            "auto" => Ok(Self::Auto),
            "always" => Ok(Self::Always),
            "never" => Ok(Self::Never),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "--color expects auto, always or never",
            )),
        }
    }

    fn ansi_stderr(self) -> bool {
        match self {
            Self::Always => true,
            Self::Never => false,
            Self::Auto => env::var_os("NO_COLOR").is_none() && is_terminal(io::stderr().as_fd()),
        }
    }
}

struct Options {
    socket: PathBuf,
    grants: teatimed::Grants,
    scrollback_lines: u32,
    color: Color,
    verbose: u8,
}

#[tokio::main(worker_threads = 2)]
async fn main() -> ExitCode {
    let options = match arguments() {
        Ok(Some(options)) => options,
        Ok(None) => return ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("teatimed: {error}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let level = match options.verbose {
        0 => tracing::Level::INFO,
        1 => tracing::Level::DEBUG,
        _ => tracing::Level::TRACE,
    };
    let ansi = options.color.ansi_stderr();
    tracing_subscriber::fmt()
        .with_writer(io::stderr)
        .with_ansi(false)
        .with_max_level(level)
        .init();
    match teatimed::serve_with_grants(
        &options.socket,
        teatimed::ServerConfig {
            scrollback_lines: options.scrollback_lines,
        },
        options.grants,
    )
    .await
    {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!(socket = %options.socket.display(), %error, "daemon failed");
            if ansi {
                eprintln!("\x1b[31mteatimed:\x1b[0m {error}");
            }
            ExitCode::FAILURE
        }
    }
}

fn parse_scrollback(value: &str) -> io::Result<u32> {
    let lines = value.parse::<u32>().map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("--scrollback expects an integer between 0 and {MAX_SCROLLBACK_LINES}"),
        )
    })?;
    if lines > MAX_SCROLLBACK_LINES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("--scrollback must be at most {MAX_SCROLLBACK_LINES}"),
        ));
    }
    Ok(lines)
}

fn arguments() -> io::Result<Option<Options>> {
    let mut args = env::args_os().skip(1);
    let mut socket = default_socket();
    let mut grants = teatimed::Grants::default();
    let mut scrollback_lines = None;
    let mut color = Color::Auto;
    let mut verbose = 0u8;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--foreground") => {}
            Some(flag @ ("--agent-capture" | "--viewer")) => {
                let spec = args
                    .next()
                    .ok_or_else(|| teatime_protocol::invalid("missing grant"))?;
                grants.add(
                    flag,
                    spec.to_str()
                        .ok_or_else(|| teatime_protocol::invalid("expected UTF-8 grant"))?,
                )?;
            }
            Some("--scrollback") => {
                let value = args
                    .next()
                    .and_then(|v| v.into_string().ok())
                    .ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::InvalidInput,
                            "--scrollback requires a line count",
                        )
                    })?;
                scrollback_lines = Some(parse_scrollback(&value)?);
            }
            Some(flag) if flag.starts_with("--scrollback=") => {
                scrollback_lines = Some(parse_scrollback(&flag["--scrollback=".len()..])?);
            }
            Some("--socket") => {
                socket = args.next().map(PathBuf::from).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "--socket requires a path")
                })?;
            }
            Some(flag) if flag.starts_with("--socket=") => {
                let value = &flag["--socket=".len()..];
                if value.is_empty() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "--socket requires a path",
                    ));
                }
                socket = PathBuf::from(value);
            }
            Some("--color") => {
                let value = args
                    .next()
                    .and_then(|v| v.into_string().ok())
                    .ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::InvalidInput,
                            "--color requires auto, always or never",
                        )
                    })?;
                color = Color::parse(&value)?;
            }
            Some(flag) if flag.starts_with("--color=") => {
                color = Color::parse(&flag["--color=".len()..])?;
            }
            Some("--verbose") => verbose = verbose.saturating_add(1),
            Some(flag) if flag.starts_with("-v") && flag[1..].bytes().all(|b| b == b'v') => {
                verbose = verbose.saturating_add(u8::try_from(flag.len() - 1).unwrap_or(u8::MAX));
            }
            Some("--version") => {
                println!("teatimed {} protocol {VERSION}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            Some("--help" | "-h") => {
                println!("{USAGE}");
                return Ok(None);
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "unknown argument",
                ));
            }
        }
    }
    let scrollback_lines = match scrollback_lines {
        Some(lines) => lines,
        None => match env::var("TEATIME_SCROLLBACK") {
            Ok(raw) if !raw.is_empty() => parse_scrollback(&raw)?,
            _ => DEFAULT_SCROLLBACK_LINES,
        },
    };
    Ok(Some(Options {
        socket,
        grants,
        scrollback_lines,
        color,
        verbose,
    }))
}
