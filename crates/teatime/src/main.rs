#![deny(unsafe_op_in_unsafe_fn)]

mod client;
mod config;
#[cfg(feature = "gui")]
mod gui;
mod storage;
mod tty;

use std::{
    env,
    io::{self, Write},
    path::PathBuf,
    process::ExitCode,
    time::Duration,
};

use teatime_protocol::{MAX_INPUT, Message, Name, Size, invalid};
use teatime_unix::default_socket;
use tokio::{
    signal::unix::{Signal, SignalKind, signal},
    time::{Instant, timeout, timeout_at},
};

use client::{Client, IO_TIMEOUT, Target, require_response};
use config::{Config, Theme};
use storage::Paths;
use tty::Tty;

const DETACH_KEY: u8 = 0x1d;
const USAGE: &str = "Usage: teatime [--socket PATH] [COMMAND]

  gui                       Open the native application (default)
  server                    Run the headless daemon in the foreground
  attach [NAME]             Attach to a session in the current terminal
  new NAME                  Create a persistent shell
  list                      List sessions and shell PIDs
  kill NAME                 End and reap a session
  config                    Open graphical settings
  config show|validate      Read or validate the current configuration
  config paths              Show XDG storage locations
  config set KEY JSON       Change a setting, e.g. appearance.toolbar '\"left\"'
  config import-theme FILE  Import a Teatime JSON theme
  config export-theme NAME FILE
  --help                    Show this help

Press Ctrl-] inside a TTY attachment to detach.";

enum Command {
    Gui,
    Server,
    Config(Vec<String>),
    New(Name),
    List,
    Attach(Option<Name>),
    Kill(Name),
    Proxy,
}

fn main() -> ExitCode {
    let (path, command) = match arguments() {
        Ok(Some(request)) => request,
        Ok(None) => return ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("teatime: {error}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let result = match command {
        Command::Gui => graphical(path, false),
        Command::Config(args) if args.is_empty() => graphical(path, true),
        Command::Config(args) => configure(&args).map(|()| 0),
        command => serve_command(path, command),
    };
    match result {
        Ok(status) => ExitCode::from(status),
        Err(error) => {
            eprintln!("teatime: {error}");
            ExitCode::FAILURE
        }
    }
}

fn arguments() -> io::Result<Option<(Option<PathBuf>, Command)>> {
    let mut args = env::args_os().skip(1);
    let mut first = args.next();
    let mut path = None;
    if first.as_deref().is_some_and(|arg| arg == "--socket") {
        path = Some(
            args.next()
                .map(PathBuf::from)
                .ok_or_else(|| invalid("--socket requires a path"))?,
        );
        first = args.next();
    }
    let mut parse_name = || {
        args.next()
            .and_then(|name| name.into_string().ok())
            .ok_or_else(|| invalid("expected a session name"))?
            .parse()
    };
    let command = match first.as_deref().and_then(|arg| arg.to_str()) {
        None if first.is_none() => Command::Gui,
        Some("gui") => Command::Gui,
        Some("server") => Command::Server,
        Some("new") => Command::New(parse_name()?),
        Some("list") => Command::List,
        Some("attach") => Command::Attach(
            args.next()
                .map(|name| {
                    name.to_str()
                        .ok_or_else(|| invalid("expected a session name"))?
                        .parse()
                })
                .transpose()?,
        ),
        Some("kill") => Command::Kill(parse_name()?),
        Some("proxy") => Command::Proxy,
        Some("config") => {
            let arguments = args
                .map(|arg| {
                    arg.into_string()
                        .map_err(|_| invalid("expected UTF-8 configuration arguments"))
                })
                .collect::<io::Result<_>>()?;
            return Ok(Some((path, Command::Config(arguments))));
        }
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

fn explicit_socket(path: Option<PathBuf>) -> Option<PathBuf> {
    path.or_else(|| env::var_os("TEATIME_SOCKET").map(PathBuf::from))
}

fn socket_for(path: Option<PathBuf>, config: &Config) -> PathBuf {
    explicit_socket(path)
        .or_else(|| config.server.socket.clone())
        .unwrap_or_else(default_socket)
}

fn graphical(path: Option<PathBuf>, settings: bool) -> io::Result<u8> {
    #[cfg(feature = "gui")]
    {
        gui::run(path, settings).map(|()| 0)
    }
    #[cfg(not(feature = "gui"))]
    {
        let _ = (path, settings);
        Err(io::Error::other(
            "this build has no GUI feature; use teatime config show or teatime --help",
        ))
    }
}

fn serve_command(path: Option<PathBuf>, command: Command) -> io::Result<u8> {
    let override_path = explicit_socket(path);
    let config = match &override_path {
        Some(_) if !matches!(command, Command::Proxy) => Config::default(),
        _ => Config::load(&Paths::discover()?)?,
    };
    let path = socket_for(override_path, &config);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let result = runtime.block_on(async {
        match command {
            Command::Server => {
                tracing_subscriber::fmt()
                    .with_ansi(false)
                    .with_writer(io::stderr)
                    .init();
                teatimed::serve(&path).await.map(|()| 0)
            }
            Command::Proxy => {
                client::start_local(&path, &Paths::discover()?.state, config.server.auto_start)
                    .await?;
                client::proxy(&path).await.map(|()| 0)
            }
            command => run(Target::Local(path), command).await,
        }
    });
    runtime.shutdown_timeout(Duration::from_millis(200));
    result
}

fn configure(args: &[String]) -> io::Result<()> {
    let paths = Paths::discover()?;
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    if args == ["paths"] {
        let socket = Config::load(&paths)
            .map(|config| socket_for(None, &config))
            .unwrap_or_else(|_| default_socket());
        println!(
            "config\t{}\nstate\t{}\ncache\t{}\nruntime\t{}",
            paths.config_file().display(),
            paths.state.display(),
            paths.cache.display(),
            socket.display()
        );
        return Ok(());
    }
    let existing = Config::load(&paths)?;
    match args.as_slice() {
        ["show"] => println!("{}", serde_json::to_string_pretty(&existing)?),
        ["validate"] => println!("Configuration is valid."),
        ["set", key, json] => {
            let mut value = serde_json::to_value(&existing)?;
            let pointer = format!("/{}", key.replace('.', "/"));
            let property = value
                .pointer_mut(&pointer)
                .ok_or_else(|| invalid("unknown setting"))?;
            *property = serde_json::from_str(json)?;
            serde_json::from_value::<Config>(value)?.save(&paths, &existing)?;
        }
        ["import-theme", path] => {
            let mut config = existing.clone();
            config
                .custom_themes
                .push(Theme::import(std::path::Path::new(path))?);
            config.save(&paths, &existing)?;
        }
        ["export-theme", name, path] => existing
            .theme(name)
            .ok_or_else(|| invalid("unknown theme"))?
            .export(std::path::Path::new(path))?,
        _ => return Err(invalid("unknown configuration command; see teatime --help")),
    }
    Ok(())
}

async fn run(target: Target, command: Command) -> io::Result<u8> {
    let request = match command {
        Command::New(name) => Message::New(name),
        Command::List => Message::List,
        Command::Kill(name) => Message::Kill(name),
        Command::Attach(name) => {
            let name = match name {
                Some(name) => name,
                None => match Client::request(&target, Message::List).await? {
                    Message::Sessions(mut sessions) if sessions.len() == 1 => {
                        sessions.remove(0).name
                    }
                    _ => {
                        return Err(invalid(
                            "specify a session name; use teatime list to see sessions",
                        ));
                    }
                },
            };
            return attach(Client::connect(&target).await?, name).await;
        }
        _ => return Err(invalid("expected a session command")),
    };
    let listing = request == Message::List;
    match Client::request(&target, request).await? {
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

async fn attach(mut client: Client, name: Name) -> io::Result<u8> {
    let mut tty = Tty::open()?;
    let size = tty.size()?;
    let resize = signal(SignalKind::window_change())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let mut hangup = signal(SignalKind::hangup())?;
    let mut quit = signal(SignalKind::quit())?;
    let result = tokio::select! {
        biased;
        _ = interrupt.recv() => Ok(130),
        _ = terminate.recv() => Ok(143),
        _ = hangup.recv() => Ok(129),
        _ = quit.recv() => Ok(131),
        result = start_attachment(&mut client, &mut tty, name, size, resize) => result,
    };
    drop(client);
    let restored = timeout(Duration::from_secs(1), tty.leave()).await;
    let status = result?;
    restored??;
    Ok(status)
}

async fn start_attachment(
    client: &mut Client,
    tty: &mut Tty,
    name: Name,
    size: Size,
    resize: Signal,
) -> io::Result<u8> {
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
    present(client, tty, size, ansi, resize).await
}

async fn present(
    client: &mut Client,
    tty: &Tty,
    mut size: Size,
    initial: String,
    mut resize: Signal,
) -> io::Result<u8> {
    timeout(IO_TIMEOUT, tty.file.write_all(initial.as_bytes())).await??;
    let mut seq = 0u64;
    let mut visible = true;
    let mut response_deadline = None;
    let mut detach_deadline = None;
    let mut buffer = [0; MAX_INPUT];
    loop {
        tokio::select! {
            _ = resize.recv(), if detach_deadline.is_none() => {
                let latest = tty.size()?;
                if latest != size {
                    size = latest;
                    visible = false;
                    client.send(Message::Resize(size)).await?;
                }
            }
            result = tty.file.read(&mut buffer), if detach_deadline.is_none() => {
                let count = result?;
                let key = buffer[..count].iter().position(|byte| *byte == DETACH_KEY);
                let input = &buffer[..key.unwrap_or(count)];
                if !input.is_empty() {
                    client.send(Message::Input(input.to_vec())).await?;
                }
                if key.is_some() || count == 0 {
                    client.send(Message::Detach).await?;
                    detach_deadline = Some(Instant::now() + IO_TIMEOUT);
                }
            }
            message = async {
                if response_deadline.is_none() && detach_deadline.is_none() && !client.reader.start().await? {
                    return require_response(None);
                }
                let end = detach_deadline.unwrap_or_else(|| {
                    *response_deadline.get_or_insert_with(|| Instant::now() + IO_TIMEOUT)
                });
                timeout_at(end, client.reader.read()).await?.and_then(require_response)
            } => match message? {
                Message::Ok if detach_deadline.is_some() => return Ok(0),
                Message::Snapshot { seq: next, size: drawn, ansi } if seq.checked_add(1) == Some(next) => {
                    response_deadline = None;
                    seq = next;
                    visible = size == drawn;
                    if visible && detach_deadline.is_none() {
                        timeout(IO_TIMEOUT, tty.file.write_all(ansi.as_bytes())).await??;
                    }
                }
                Message::Update { seq: next, ansi } if seq.checked_add(1) == Some(next) => {
                    response_deadline = None;
                    seq = next;
                    if visible && detach_deadline.is_none() {
                        timeout(IO_TIMEOUT, tty.file.write_all(ansi.as_bytes())).await??;
                    }
                }
                Message::Exit(status) => return Ok(u8::try_from(status).unwrap_or(1)),
                _ => return Err(invalid("unexpected display frame; reattach for a fresh snapshot")),
            }
        }
    }
}
