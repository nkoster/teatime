#![deny(unsafe_op_in_unsafe_fn)]

mod action;
mod cli;
mod client;
mod config;
#[cfg(feature = "gui")]
mod gui;
mod keybind;
mod service;
mod storage;
mod tty;

use std::{
    env,
    io::{self, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    time::Duration,
};

use teatime_protocol::{ANSI_DISPLAY, ErrorCode, MAX_INPUT, Message, Name, Size, VERSION, invalid};
use teatime_unix::default_socket;
use tokio::{
    signal::unix::{Signal, SignalKind, signal},
    time::{Instant, timeout, timeout_at},
};

use cli::{
    Command, GlobalOptions, MAIN_USAGE, ParseOutcome, ServerCommand, ServerSpec, SessionTarget,
};
use client::{Client, StartOutcome, Target, require_response};
use config::{Config, Theme};
use storage::Paths;
use tty::Tty;

const DETACH_KEY: u8 = 0x1d;
const EXIT_STOPPED: u8 = 3;

fn main() -> ExitCode {
    let (options, command) = match cli::parse_env() {
        Ok(ParseOutcome::Run(options, command)) => (options, command),
        Ok(ParseOutcome::Help(text)) => {
            println!("{text}");
            return ExitCode::SUCCESS;
        }
        Err(error) => {
            eprintln!("teatime: {error}\n{MAIN_USAGE}");
            return ExitCode::from(2);
        }
    };
    let color = options.color;
    let result = match command {
        Command::Gui => graphical(&options, false),
        Command::Config(args) if args.is_empty() => graphical(&options, true),
        Command::Config(args) => {
            init_tracing(options.verbose, false);
            configure(&args, options.json).map(|()| 0)
        }
        command => dispatch_cli(options, command),
    };
    match result {
        Ok(status) => ExitCode::from(status),
        Err(error) => {
            if color.ansi_stderr() {
                eprintln!("\x1b[31mteatime:\x1b[0m {error}");
            } else {
                eprintln!("teatime: {error}");
            }
            ExitCode::FAILURE
        }
    }
}

fn init_tracing(verbose: u8, daemon: bool) {
    let level = if daemon {
        match verbose {
            0 => tracing::Level::INFO,
            1 => tracing::Level::DEBUG,
            _ => tracing::Level::TRACE,
        }
    } else {
        match verbose {
            0 => return,
            1 => tracing::Level::INFO,
            2 => tracing::Level::DEBUG,
            _ => tracing::Level::TRACE,
        }
    };
    let _ = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(io::stderr)
        .with_max_level(level)
        .try_init();
}

#[cfg_attr(not(feature = "gui"), allow(dead_code))]
pub(crate) fn socket_for(path: Option<PathBuf>, config: &Config) -> PathBuf {
    path.or_else(|| env::var_os("TEATIME_SOCKET").map(PathBuf::from))
        .or_else(|| config.server.socket.clone())
        .unwrap_or_else(default_socket)
}

fn graphical(options: &GlobalOptions, settings: bool) -> io::Result<u8> {
    let socket = match &options.server {
        None => None,
        Some(ServerSpec::Socket(path)) => Some(path.clone()),
        Some(ServerSpec::Server(raw)) => {
            let config = Config::load(&Paths::discover()?)?;
            match Target::resolve_server_str(raw, &config)? {
                Target::Local(path) => Some(path),
                Target::Ssh(_) => {
                    return Err(invalid(
                        "graphical launch accepts a local socket path; configure remote hosts in Settings",
                    ));
                }
            }
        }
    };
    #[cfg(feature = "gui")]
    {
        gui::run(socket, settings).map(|()| 0)
    }
    #[cfg(not(feature = "gui"))]
    {
        let _ = (socket, settings);
        Err(io::Error::other(
            "this build has no GUI feature; use teatime config show or teatime --help",
        ))
    }
}

fn load_paths_and_config(
    options: &GlobalOptions,
    command: &Command,
) -> io::Result<(Option<Paths>, Config)> {
    let needs_config = match (&options.server, command) {
        (Some(ServerSpec::Socket(_)), Command::Proxy | Command::Server(_)) => true,
        (Some(ServerSpec::Socket(_)), _) => false,
        _ => true,
    };
    if !needs_config {
        return Ok((Paths::discover().ok(), Config::default()));
    }
    let paths = Paths::discover()?;
    let config = Config::load(&paths)?;
    Ok((Some(paths), config))
}

fn dispatch_cli(options: GlobalOptions, command: Command) -> io::Result<u8> {
    let is_daemon = matches!(command, Command::Server(ServerCommand::Run));
    init_tracing(options.verbose, is_daemon);
    let (paths, config) = load_paths_and_config(&options, &command)?;

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let result = runtime.block_on(async {
        match command {
            Command::Server(subcommand) => {
                run_server_command(&options, paths.as_ref(), &config, subcommand).await
            }
            Command::Proxy => {
                let target = Target::resolve(options.server.as_ref(), &config)?;
                let path = require_local_target(&target, "proxy")?;
                let paths = paths.ok_or_else(|| io::Error::other("could not resolve XDG paths"))?;
                let auto_start = options.autostart.unwrap_or(config.server.auto_start);
                client::start_local_with_timeout(path, &paths.state, auto_start, options.timeout)
                    .await?;
                client::proxy(path, options.timeout).await.map(|()| 0)
            }
            command => run_session_command(&options, paths.as_ref(), &config, command).await,
        }
    });
    runtime.shutdown_timeout(Duration::from_millis(200));
    result
}

fn require_local_target<'a>(target: &'a Target, subcommand: &str) -> io::Result<&'a Path> {
    target.local_path().ok_or_else(|| {
        invalid(format!(
            "`{subcommand}` only operates on a local server socket"
        ))
    })
}

async fn run_server_command(
    options: &GlobalOptions,
    paths: Option<&Paths>,
    config: &Config,
    command: ServerCommand,
) -> io::Result<u8> {
    let target = Target::resolve(options.server.as_ref(), config)?;
    match command {
        ServerCommand::Run => {
            let path = require_local_target(&target, "server run")?;
            teatimed::serve(path).await.map(|()| 0)
        }
        ServerCommand::Start => {
            let path = require_local_target(&target, "server start")?;
            let paths = paths.ok_or_else(|| io::Error::other("could not resolve XDG paths"))?;
            let outcome =
                client::start_local_with_timeout(path, &paths.state, true, options.timeout).await?;
            let state = match outcome {
                StartOutcome::Started => "started",
                StartOutcome::AlreadyRunning => "already_running",
            };
            if options.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "status": state,
                        "server": target.display_address(),
                    }))?
                );
            } else {
                match outcome {
                    StartOutcome::Started => {
                        println!("Server started at {}", target.display_address());
                    }
                    StartOutcome::AlreadyRunning => {
                        println!("Server is already running at {}", target.display_address());
                    }
                }
            }
            Ok(0)
        }
        ServerCommand::Stop => {
            client::request_shutdown(&target, options.timeout).await?;
            if options.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "status": "stopped",
                        "server": target.display_address(),
                    }))?
                );
            } else {
                println!("Server stopped ({}).", target.display_address());
            }
            Ok(0)
        }
        ServerCommand::Status => {
            let status = client::query_status(&target, options.timeout).await?;
            match status {
                Some(info) => {
                    if options.json {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&serde_json::json!({
                                "running": true,
                                "server": target.display_address(),
                                "pid": info.pid,
                                "protocol_version": VERSION,
                                "uptime_secs": info.uptime_secs,
                                "sessions": info.session_count,
                                "max_sessions": info.max_sessions,
                                "connections": info.connection_count,
                                "max_connections": info.max_connections,
                            }))?
                        );
                    } else {
                        let state = if options.color.ansi_stdout() {
                            "\x1b[32mrunning\x1b[0m"
                        } else {
                            "running"
                        };
                        println!("status\t{state}");
                        println!("server\t{}", target.display_address());
                        println!("pid\t{}", info.pid);
                        println!("protocol\tv{VERSION}");
                        println!("uptime\t{}s", info.uptime_secs);
                        println!("sessions\t{}/{}", info.session_count, info.max_sessions);
                        println!(
                            "connections\t{}/{}",
                            info.connection_count, info.max_connections
                        );
                    }
                    Ok(0)
                }
                None => {
                    if options.json {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&serde_json::json!({
                                "running": false,
                                "server": target.display_address(),
                            }))?
                        );
                    } else {
                        let state = if options.color.ansi_stdout() {
                            "\x1b[33mstopped\x1b[0m"
                        } else {
                            "stopped"
                        };
                        println!("status\t{state}");
                        println!("server\t{}", target.display_address());
                    }
                    Ok(EXIT_STOPPED)
                }
            }
        }
        ServerCommand::Logs { lines, follow } => {
            let _ = require_local_target(&target, "server logs")?;
            let paths = paths.ok_or_else(|| io::Error::other("could not resolve XDG paths"))?;
            service::stream_logs(&paths.state, lines, follow)
                .await
                .map(|()| 0)
        }
        ServerCommand::Install { enable } => {
            let _ = require_local_target(&target, "server install")?;
            let paths = paths.ok_or_else(|| io::Error::other("could not resolve XDG paths"))?;
            let config_home = paths
                .config
                .parent()
                .ok_or_else(|| io::Error::other("could not determine XDG config home"))?;
            let explicit_socket = options
                .server
                .as_ref()
                .and_then(|_| target.local_path().map(Path::to_path_buf));
            let exe = env::current_exe()?;
            let report =
                service::install_service(config_home, &exe, explicit_socket.as_deref(), enable)?;
            if options.json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!("{:?}\t{}", report.state, report.path.display());
            }
            Ok(0)
        }
        ServerCommand::Uninstall { disable } => {
            let _ = require_local_target(&target, "server uninstall")?;
            let paths = paths.ok_or_else(|| io::Error::other("could not resolve XDG paths"))?;
            let config_home = paths
                .config
                .parent()
                .ok_or_else(|| io::Error::other("could not determine XDG config home"))?;
            let report = service::uninstall_service(config_home, disable)?;
            if options.json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!("{:?}\t{}", report.state, report.path.display());
            }
            Ok(0)
        }
    }
}

fn resolve_scoped_target(
    options: &GlobalOptions,
    config: &Config,
    scoped_server: Option<&str>,
) -> io::Result<Target> {
    match scoped_server {
        Some(server) => {
            if options.server.is_some() {
                return Err(invalid(
                    "cannot combine HOST/NAME with -S/--server or --socket",
                ));
            }
            Target::resolve_server_str(server, config)
        }
        None => Target::resolve(options.server.as_ref(), config),
    }
}

async fn run_session_command(
    options: &GlobalOptions,
    paths: Option<&Paths>,
    config: &Config,
    command: Command,
) -> io::Result<u8> {
    let auto_start = options.autostart.unwrap_or(config.server.auto_start);
    let state_dir = paths.map(|p| p.state.as_path());

    match command {
        Command::New(name) => {
            let target = Target::resolve(options.server.as_ref(), config)?;
            let mut client = Client::connect_auto(
                &target,
                ANSI_DISPLAY,
                options.timeout,
                state_dir,
                auto_start,
            )
            .await?;
            client.send(Message::New(name)).await?;
            match client.receive().await? {
                Message::Ok => Ok(0),
                _ => Err(invalid("unexpected daemon response")),
            }
        }
        Command::List => {
            let target = Target::resolve(options.server.as_ref(), config)?;
            let mut client = Client::connect_auto(
                &target,
                ANSI_DISPLAY,
                options.timeout,
                state_dir,
                auto_start,
            )
            .await?;
            client.send(Message::List).await?;
            let Message::Sessions(sessions) = client.receive().await? else {
                return Err(invalid("unexpected daemon response"));
            };
            if options.json {
                let json_rows: Vec<_> = sessions
                    .iter()
                    .map(|s| serde_json::json!({ "name": s.name.to_string(), "pid": s.pid }))
                    .collect();
                println!("{}", serde_json::to_string_pretty(&json_rows)?);
            } else {
                let mut out = io::stdout().lock();
                for entry in sessions {
                    writeln!(out, "{}\t{}", entry.name, entry.pid)?;
                }
            }
            Ok(0)
        }
        Command::Kill(target_arg) => {
            let (scoped, name) = match target_arg {
                SessionTarget::Name(name) => (None, name),
                SessionTarget::Scoped { server, name } => (Some(server), name),
            };
            let target = resolve_scoped_target(options, config, scoped.as_deref())?;
            match Client::request_with_timeout(&target, Message::Kill(name), options.timeout)
                .await?
            {
                Message::Ok => Ok(0),
                _ => Err(invalid("unexpected daemon response")),
            }
        }
        Command::Attach(target_arg) => {
            let (scoped, name) = match target_arg {
                None => (None, None),
                Some(SessionTarget::Name(name)) => (None, Some(name)),
                Some(SessionTarget::Scoped { server, name }) => (Some(server), Some(name)),
            };
            let target = resolve_scoped_target(options, config, scoped.as_deref())?;
            let name = match name {
                Some(name) => name,
                None => {
                    let mut list_client = Client::connect_auto(
                        &target,
                        ANSI_DISPLAY,
                        options.timeout,
                        state_dir,
                        auto_start,
                    )
                    .await?;
                    list_client.send(Message::List).await?;
                    match list_client.receive().await? {
                        Message::Sessions(mut sessions) if sessions.len() == 1 => {
                            sessions.remove(0).name
                        }
                        _ => {
                            return Err(invalid(
                                "specify a session name; use teatime list to see sessions",
                            ));
                        }
                    }
                }
            };
            let client = Client::connect_auto(
                &target,
                ANSI_DISPLAY,
                options.timeout,
                state_dir,
                auto_start,
            )
            .await?;
            attach(client, name).await
        }
        Command::Connect { server, session } => {
            if options.server.is_some() {
                return Err(invalid(
                    "cannot combine `connect HOST` with -S/--server or --socket",
                ));
            }
            let target = Target::resolve_server_str(&server, config)?;
            let name = match session {
                Some(name) => {
                    ensure_session(&target, &name, options.timeout, state_dir, auto_start).await?;
                    name
                }
                None => {
                    let mut list_client = Client::connect_auto(
                        &target,
                        ANSI_DISPLAY,
                        options.timeout,
                        state_dir,
                        auto_start,
                    )
                    .await?;
                    list_client.send(Message::List).await?;
                    let Message::Sessions(mut sessions) = list_client.receive().await? else {
                        return Err(invalid("unexpected daemon response"));
                    };
                    match sessions.len() {
                        0 => {
                            let default_name: Name = "main".parse()?;
                            ensure_session(
                                &target,
                                &default_name,
                                options.timeout,
                                state_dir,
                                auto_start,
                            )
                            .await?;
                            default_name
                        }
                        1 => sessions.remove(0).name,
                        _ => {
                            let names = sessions
                                .iter()
                                .map(|s| s.name.to_string())
                                .collect::<Vec<_>>()
                                .join(", ");
                            return Err(invalid(format!(
                                "multiple sessions exist on {server} ({names}); run `teatime attach {server}/<NAME>`"
                            )));
                        }
                    }
                }
            };
            let client = Client::connect_auto(
                &target,
                ANSI_DISPLAY,
                options.timeout,
                state_dir,
                auto_start,
            )
            .await?;
            attach(client, name).await
        }
        _ => Err(invalid("expected a session command")),
    }
}

async fn ensure_session(
    target: &Target,
    name: &Name,
    io_timeout: Duration,
    state_dir: Option<&Path>,
    auto_start: bool,
) -> io::Result<()> {
    let mut client =
        Client::connect_auto(target, ANSI_DISPLAY, io_timeout, state_dir, auto_start).await?;
    client.send(Message::New(name.clone())).await?;
    match client.reply().await? {
        Some(
            Message::Ok
            | Message::Error {
                code: ErrorCode::Exists,
                ..
            },
        ) => Ok(()),
        response => {
            require_response(response)?;
            Err(invalid("unexpected new-session response"))
        }
    }
}

fn configure(args: &[String], json: bool) -> io::Result<()> {
    let paths = Paths::discover()?;
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    if args == ["paths"] {
        let socket = Config::load(&paths)
            .map(|config| socket_for(None, &config))
            .unwrap_or_else(|_| default_socket());
        if json {
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "config": paths.config_file(),
                    "state": paths.state,
                    "cache": paths.cache,
                    "runtime": socket,
                }))?
            );
        } else {
            println!(
                "config\t{}\nstate\t{}\ncache\t{}\nruntime\t{}",
                paths.config_file().display(),
                paths.state.display(),
                paths.cache.display(),
                socket.display()
            );
        }
        return Ok(());
    }
    let existing = Config::load(&paths)?;
    match args.as_slice() {
        ["show"] => println!("{}", serde_json::to_string_pretty(&existing)?),
        ["bindings"] => {
            let bindings = existing.active_bindings(Some(&paths))?;
            if json {
                let rows: Vec<_> = bindings
                    .iter()
                    .map(|binding| {
                        serde_json::json!({
                            "keys": binding.keys,
                            "expanded": binding.expanded_keys(),
                            "action": binding.action.name(),
                            "args": binding.action.args_value(),
                            "source": binding.source,
                        })
                    })
                    .collect();
                println!("{}", serde_json::to_string_pretty(&rows)?);
            } else {
                let mut out = io::stdout().lock();
                for binding in bindings {
                    writeln!(
                        out,
                        "{}\t{}\t{}\t{}\t{}",
                        binding.keys,
                        binding.expanded_keys(),
                        binding.action.name(),
                        binding.action.args_display(),
                        binding.source
                    )?;
                }
            }
        }
        ["validate"] => {
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "valid": true,
                        "path": paths.config_file(),
                    }))?
                );
            } else {
                println!("Configuration is valid.");
            }
        }
        ["set", key, value_json] => {
            let mut value = serde_json::to_value(&existing)?;
            let pointer = format!("/{}", key.replace('.', "/"));
            let property = value
                .pointer_mut(&pointer)
                .ok_or_else(|| invalid("unknown setting"))?;
            *property = serde_json::from_str(value_json)?;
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
        _ => {
            return Err(invalid(
                "unknown configuration command; see teatime config --help",
            ));
        }
    }
    Ok(())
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
    let io_timeout = client.timeout();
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

    timeout(io_timeout, tty.enter()).await??;
    present(client, tty, size, ansi, resize).await
}

async fn present(
    client: &mut Client,
    tty: &Tty,
    mut size: Size,
    initial: String,
    mut resize: Signal,
) -> io::Result<u8> {
    let io_timeout = client.timeout();
    timeout(io_timeout, tty.file.write_all(initial.as_bytes())).await??;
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
                    detach_deadline = Some(Instant::now() + io_timeout);
                }
            }
            message = async {
                if response_deadline.is_none() && detach_deadline.is_none() && !client.reader.start().await? {
                    return require_response(None);
                }
                let end = detach_deadline.unwrap_or_else(|| {
                    *response_deadline.get_or_insert_with(|| Instant::now() + io_timeout)
                });
                timeout_at(end, client.reader.read()).await?.and_then(require_response)
            } => match message? {
                Message::Ok if detach_deadline.is_some() => return Ok(0),
                Message::Snapshot { seq: next, size: drawn, ansi } if seq.checked_add(1) == Some(next) => {
                    response_deadline = None;
                    seq = next;
                    visible = size == drawn;
                    if visible && detach_deadline.is_none() {
                        timeout(io_timeout, tty.file.write_all(ansi.as_bytes())).await??;
                    }
                }
                Message::Update { seq: next, ansi } if seq.checked_add(1) == Some(next) => {
                    response_deadline = None;
                    seq = next;
                    if visible && detach_deadline.is_none() {
                        timeout(io_timeout, tty.file.write_all(ansi.as_bytes())).await??;
                    }
                }
                Message::Exit(status) => return Ok(u8::try_from(status).unwrap_or(1)),
                _ => return Err(invalid("unexpected display frame; reattach for a fresh snapshot")),
            }
        }
    }
}
