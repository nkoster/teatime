#![deny(unsafe_op_in_unsafe_fn)]

mod cli;
mod client;
mod control;
#[cfg(feature = "gui")]
mod gui;
mod list;
mod remote;
mod service;
mod skill;
mod storage;
mod transport;
mod tty;
mod viewer;

use std::{
    env,
    io::{self, Write},
    os::fd::AsFd,
    path::{Path, PathBuf},
    process::ExitCode,
    time::Duration,
};

use serde_json::json;
use teatime_protocol::{
    AGENT_IO, ANSI_DISPLAY, ATTACH_CAPABILITIES, EXTENDED_SGR, ErrorCode, HISTORY, HISTORY_STREAM,
    LayoutNode, MAX_HISTORY, MAX_INPUT, MULTI_ATTACH, MULTIPLEX, Message, Name, PaneTarget,
    READ_ONLY, SCROLLBACK, SCROLLBACK_PAGE, SEARCH_CASE_SENSITIVE, SEARCH_REGEX, SESSION_INFO,
    SESSION_RENAME, SessionLayout, SplitAxis, VERSION, invalid,
};
use teatime_unix::{default_socket, is_terminal, terminal_size};
use tokio::{
    signal::unix::{Signal, SignalKind, signal},
    time::{Instant, timeout, timeout_at},
};

#[cfg(feature = "gui")]
use teatime_config::keybind;
use teatime_config::{
    action, config,
    lua::Layer,
    migration::{Migration, Source},
};

use action::Action;
use cli::{
    Command, GlobalOptions, MAIN_USAGE, PaneCommand, ParseOutcome, ServerCommand, ServerSpec,
    SessionCommand, SessionTarget, WindowCommand,
};
use client::{AttachTarget, Client, Reconnect, Snapshot, StartOutcome, Target, require_response};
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
        Command::Version => {
            println!("teatime {} protocol {VERSION}", env!("CARGO_PKG_VERSION"));
            Ok(0)
        }
        Command::Gui => graphical(&options, false),
        Command::Config(args) if args.is_empty() => graphical(&options, true),
        Command::Config(args) => {
            init_tracing(options.verbose, false);
            configure(&args, options.json).map(|()| 0)
        }
        Command::SkillSetup { agent, check } => skill::setup(&agent, check, options.json),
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
                Target::Ssh(_) | Target::Tailscale(_) => {
                    return Err(invalid(
                        "graphical launch accepts a local socket path; configure remote hosts in Settings",
                    ));
                }
            }
        }
    };
    #[cfg(feature = "gui")]
    {
        gui::run(
            socket,
            settings,
            options.client_label.clone(),
            options.timeout,
        )
        .map(|()| 0)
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
        (
            Some(ServerSpec::Socket(_)),
            Command::Server(ServerCommand::Run {
                scrollback: Some(_),
                ..
            }),
        ) => false,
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
    let is_daemon = matches!(command, Command::Server(ServerCommand::Run { .. }));
    init_tracing(options.verbose, is_daemon);
    let (paths, config) = if matches!(
        command,
        Command::Remote(_) | Command::Server(ServerCommand::Tailscale(_))
    ) {
        (None, Config::default())
    } else {
        load_paths_and_config(&options, &command)?
    };

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let result = runtime.block_on(async {
        match command {
            Command::Remote(subcommand) => remote::run(&options, subcommand).await.map(|()| 0),
            Command::Server(ServerCommand::Tailscale(subcommand)) => {
                remote::tailscale(&options, subcommand).await.map(|()| 0)
            }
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

fn write_json(payload: &impl serde::Serialize) -> io::Result<()> {
    let mut out = io::stdout().lock();
    serde_json::to_writer_pretty(&mut out, payload)?;
    writeln!(out)
}

fn acknowledge(json: bool, payload: serde_json::Value) -> io::Result<u8> {
    if json {
        write_json(&payload)?;
    }
    Ok(0)
}

async fn run_server_command(
    options: &GlobalOptions,
    paths: Option<&Paths>,
    config: &Config,
    command: ServerCommand,
) -> io::Result<u8> {
    let target = Target::resolve(options.server.as_ref(), config)?;
    match command {
        ServerCommand::Tailscale(_) => Err(invalid("unexpected local server subcommand")),
        ServerCommand::Run { scrollback, grants } => {
            let path = require_local_target(&target, "server run")?;
            let scrollback_lines = scrollback.unwrap_or(config.terminal.scrollback_lines);
            teatimed::serve_with_grants(path, teatimed::ServerConfig { scrollback_lines }, *grants)
                .await
                .map(|()| 0)
        }
        ServerCommand::Start { scrollback } => {
            let path = require_local_target(&target, "server start")?;
            let paths = paths.ok_or_else(|| io::Error::other("could not resolve XDG paths"))?;
            let scrollback_lines = scrollback.unwrap_or(config.terminal.scrollback_lines);
            let outcome = client::start_local_configured(
                path,
                &paths.state,
                true,
                options.timeout,
                Some(scrollback_lines),
            )
            .await?;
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
            client.send(Message::New(name.clone())).await?;
            match client.receive().await? {
                Message::Ok => acknowledge(
                    options.json,
                    json!({"ok": true, "session": name.to_string()}),
                ),
                _ => Err(invalid("unexpected daemon response")),
            }
        }
        Command::List => {
            let target = Target::resolve(options.server.as_ref(), config)?;
            let mut client = Client::connect_auto_negotiated(
                &target,
                ANSI_DISPLAY,
                SESSION_INFO,
                options.timeout,
                state_dir,
                auto_start,
            )
            .await?;
            let listing = client.list_sessions().await?;
            if options.json {
                write_json(&list::listing_to_json(&listing))?;
            } else {
                let stdout = io::stdout();
                let tty_width = if is_terminal(stdout.as_fd()) {
                    Some(
                        terminal_size(stdout.as_fd())
                            .map(|size| usize::from(size.cols().get()))
                            .unwrap_or(80),
                    )
                } else {
                    None
                };
                let home = target.local_path().and_then(|_| env::var("HOME").ok());
                let mut out = stdout.lock();
                list::write_listing(
                    &mut out,
                    &listing,
                    tty_width,
                    options.color.ansi_stdout(),
                    home.as_deref(),
                )?;
            }
            Ok(0)
        }
        Command::Rename { target, new_name } => {
            let (scoped, old_name) = match target {
                SessionTarget::Name(name) => (None, name),
                SessionTarget::Scoped { server, name } => (Some(server), name),
            };
            let target = resolve_scoped_target(options, config, scoped.as_deref())?;
            let mut client = Client::connect_with_timeout(
                &target,
                ANSI_DISPLAY | SESSION_RENAME,
                options.timeout,
            )
            .await?;
            client
                .send(Message::RenameSession {
                    old: old_name.clone(),
                    new: new_name.clone(),
                })
                .await?;
            match client.receive().await? {
                Message::Ok => acknowledge(
                    options.json,
                    json!({
                        "ok": true,
                        "old": old_name.to_string(),
                        "session": new_name.to_string(),
                    }),
                ),
                _ => Err(invalid("unexpected daemon response")),
            }
        }
        Command::Kill(target_arg) => {
            let (scoped, name) = match target_arg {
                SessionTarget::Name(name) => (None, name),
                SessionTarget::Scoped { server, name } => (Some(server), name),
            };
            let target = resolve_scoped_target(options, config, scoped.as_deref())?;
            match Client::request_with_timeout(
                &target,
                Message::Kill(name.clone()),
                options.timeout,
            )
            .await?
            {
                Message::Ok => acknowledge(
                    options.json,
                    json!({"ok": true, "session": name.to_string()}),
                ),
                _ => Err(invalid("unexpected daemon response")),
            }
        }
        Command::Capture {
            target: pane,
            offset,
            lines,
            history,
        } => {
            let target = Target::resolve(options.server.as_ref(), config)?;
            let mut client = if let Some(uid) = options.owner_uid {
                let path = require_local_target(&target, "agent capture")?;
                Client::connect_agent(path, uid, options.timeout).await?
            } else {
                Client::connect_auto(
                    &target,
                    ANSI_DISPLAY | AGENT_IO,
                    options.timeout,
                    state_dir,
                    auto_start,
                )
                .await?
            };
            client
                .send(Message::Capture {
                    target: pane,
                    offset,
                    limit: lines,
                    history,
                })
                .await?;
            let Message::ScrollbackSlice {
                total_lines,
                offset: actual_offset,
                rows,
            } = client.receive().await?
            else {
                return Err(invalid("unexpected capture response"));
            };
            let expected = total_lines
                .saturating_sub(actual_offset)
                .min(u32::from(lines)) as usize;
            if actual_offset != offset.min(total_lines)
                || rows.len() > expected
                || rows.iter().any(|row| row.chars().any(char::is_control))
            {
                return Err(invalid("invalid capture response"));
            }
            if options.json {
                write_json(&json!({
                    "total_lines": total_lines,
                    "offset": actual_offset,
                    "truncated": rows.len() < expected,
                    "rows": rows,
                }))?;
            } else {
                let mut out = io::stdout().lock();
                for row in &rows {
                    writeln!(out, "{row}")?;
                }
                if rows.len() < expected {
                    eprintln!(
                        "teatime: capture reached its byte limit; use --offset to read earlier rows"
                    );
                }
            }
            Ok(0)
        }
        Command::History {
            target: pane_target,
            offset,
            lines,
            ansi,
        } => {
            let target = Target::resolve(options.server.as_ref(), config)?;
            let mut client = Client::connect_auto_negotiated(
                &target,
                ANSI_DISPLAY,
                SCROLLBACK | HISTORY | HISTORY_STREAM | EXTENDED_SGR,
                options.timeout,
                state_dir,
                auto_start,
            )
            .await?;
            let (total_lines, actual_offset, rows) = if client.supports(SCROLLBACK) {
                let (total, actual, mut rows) = client
                    .read_scrollback(&target, pane_target, offset, lines)
                    .await?;
                if !ansi {
                    for row in &mut rows {
                        *row = strip_sgr(row);
                    }
                }
                (total, actual, rows)
            } else if client.supports(HISTORY)
                && offset == 0
                && !ansi
                && lines <= MAX_HISTORY
                && let PaneTarget::Session(name) = pane_target
            {
                client.send(Message::History { name, lines }).await?;
                match client.receive().await? {
                    Message::HistoryText(text) => {
                        let rows: Vec<String> = text.lines().map(ToOwned::to_owned).collect();
                        let total = u32::try_from(rows.len()).unwrap_or(u32::MAX);
                        (total, 0, rows)
                    }
                    _ => return Err(invalid("unexpected history response")),
                }
            } else {
                return Err(invalid(
                    "daemon does not support deep scrollback queries (capability bit 5)",
                ));
            };
            if options.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "total_lines": total_lines,
                        "offset": actual_offset,
                        "rows": rows,
                    }))?
                );
            } else {
                let mut out = io::stdout().lock();
                for row in rows {
                    writeln!(out, "{row}")?;
                }
            }
            Ok(0)
        }
        Command::Search {
            target: pane_target,
            query,
            case_sensitive,
            regex,
            max_matches,
        } => {
            let target = Target::resolve(options.server.as_ref(), config)?;
            let mut client = Client::connect_auto(
                &target,
                ANSI_DISPLAY | SCROLLBACK,
                options.timeout,
                state_dir,
                auto_start,
            )
            .await?;
            let mut flags = 0u8;
            if case_sensitive {
                flags |= SEARCH_CASE_SENSITIVE;
            }
            if regex {
                flags |= SEARCH_REGEX;
            }
            client
                .send(Message::SearchQuery {
                    target: pane_target,
                    query,
                    flags,
                    max_matches,
                })
                .await?;
            let Message::SearchResults {
                total_scrollback,
                screen_rows,
                truncated,
                hits,
            } = client.receive().await?
            else {
                return Err(invalid("unexpected search response"));
            };
            if options.json {
                let hit_rows: Vec<_> = hits
                    .iter()
                    .map(|h| {
                        serde_json::json!({
                            "line": h.line,
                            "col": h.col,
                            "len": h.len,
                            "preview": h.preview,
                        })
                    })
                    .collect();
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "total_scrollback": total_scrollback,
                        "screen_rows": screen_rows,
                        "truncated": truncated,
                        "hits": hit_rows,
                    }))?
                );
            } else {
                let mut out = io::stdout().lock();
                for hit in &hits {
                    writeln!(out, "{}:{}\t{}", hit.line, hit.col, hit.preview)?;
                }
                if truncated {
                    eprintln!(
                        "teatime: search results truncated at {} matches",
                        hits.len()
                    );
                }
            }
            Ok(0)
        }
        Command::Attach(target_arg) => {
            let (scoped, name) = match target_arg {
                None => (None, None),
                Some(SessionTarget::Name(name)) => (None, Some(name)),
                Some(SessionTarget::Scoped { server, name }) => (Some(server), Some(name)),
            };
            let target = resolve_scoped_target(options, config, scoped.as_deref())?;
            if options.read_only {
                let name = name.ok_or_else(|| invalid("specify a session to view"))?;
                return view(options, &target, AttachTarget::Session(name)).await;
            }
            let name = match name {
                Some(name) => name,
                None => {
                    let mut list_client = Client::connect_auto(
                        &target,
                        ATTACH_CAPABILITIES,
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
            let optional = tty_capabilities(options.exclusive);
            let client = Client::connect_auto_negotiated(
                &target,
                ATTACH_CAPABILITIES,
                optional,
                options.timeout,
                state_dir,
                auto_start,
            )
            .await?;
            attach(
                client,
                &target,
                AttachTarget::Session(name),
                ATTACH_CAPABILITIES,
                optional,
                None,
            )
            .await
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
                        ATTACH_CAPABILITIES,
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
            let optional = tty_capabilities(options.exclusive);
            let client = Client::connect_auto_negotiated(
                &target,
                ATTACH_CAPABILITIES,
                optional,
                options.timeout,
                state_dir,
                auto_start,
            )
            .await?;
            attach(
                client,
                &target,
                AttachTarget::Session(name),
                ATTACH_CAPABILITIES,
                optional,
                None,
            )
            .await
        }
        Command::Session(SessionCommand::Layout(name)) => {
            let target = Target::resolve(options.server.as_ref(), config)?;
            let mut client = Client::connect_auto(
                &target,
                ANSI_DISPLAY | MULTIPLEX,
                options.timeout,
                state_dir,
                auto_start,
            )
            .await?;
            client.send(Message::LayoutQuery(name)).await?;
            let Message::Layout(layout) = client.receive().await? else {
                return Err(invalid("unexpected daemon layout response"));
            };
            if options.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&layout_to_json(&layout))?
                );
            } else {
                print_layout(&layout)?;
            }
            Ok(0)
        }
        Command::Window(win_cmd) => {
            let target = Target::resolve(options.server.as_ref(), config)?;
            let mut client = Client::connect_auto(
                &target,
                ANSI_DISPLAY | MULTIPLEX,
                options.timeout,
                state_dir,
                auto_start,
            )
            .await?;
            match win_cmd {
                WindowCommand::New { session, title } => {
                    client.send(Message::NewWindow { session, title }).await?;
                    let Message::PaneCreated {
                        window_id,
                        pane_id,
                        pid,
                    } = client.receive().await?
                    else {
                        return Err(invalid("unexpected new-window response"));
                    };
                    if options.json {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&serde_json::json!({
                                "window_id": window_id,
                                "pane_id": pane_id,
                                "pid": pid,
                            }))?
                        );
                    } else {
                        println!("{window_id}\t{pane_id}\t{pid}");
                    }
                    Ok(0)
                }
                WindowCommand::Rename {
                    session,
                    window_id,
                    title,
                } => {
                    client
                        .send(Message::RenameWindow {
                            session,
                            window_id,
                            title,
                        })
                        .await?;
                    match client.receive().await? {
                        Message::Ok => {
                            acknowledge(options.json, json!({"ok": true, "window_id": window_id}))
                        }
                        _ => Err(invalid("unexpected rename-window response")),
                    }
                }
            }
        }
        Command::Pane(pane_cmd) => {
            let target = Target::resolve(options.server.as_ref(), config)?;
            match pane_cmd {
                PaneCommand::Split {
                    session,
                    pane_id,
                    axis,
                } => {
                    let mut client = Client::connect_auto(
                        &target,
                        ANSI_DISPLAY | MULTIPLEX,
                        options.timeout,
                        state_dir,
                        auto_start,
                    )
                    .await?;
                    client
                        .send(Message::SplitPane {
                            session,
                            pane_id,
                            axis,
                        })
                        .await?;
                    let Message::PaneCreated {
                        window_id,
                        pane_id,
                        pid,
                    } = client.receive().await?
                    else {
                        return Err(invalid("unexpected split-pane response"));
                    };
                    if options.json {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&serde_json::json!({
                                "window_id": window_id,
                                "pane_id": pane_id,
                                "pid": pid,
                            }))?
                        );
                    } else {
                        println!("{window_id}\t{pane_id}\t{pid}");
                    }
                    Ok(0)
                }
                PaneCommand::Close { session, pane_id } => {
                    let mut client = Client::connect_with_timeout(
                        &target,
                        ANSI_DISPLAY | MULTIPLEX,
                        options.timeout,
                    )
                    .await?;
                    client.send(Message::ClosePane { session, pane_id }).await?;
                    match client.receive().await? {
                        Message::Ok => {
                            acknowledge(options.json, json!({"ok": true, "pane_id": pane_id}))
                        }
                        _ => Err(invalid("unexpected close-pane response")),
                    }
                }
                PaneCommand::Select {
                    session,
                    window_id,
                    pane_id,
                } => {
                    let mut client = Client::connect_with_timeout(
                        &target,
                        ANSI_DISPLAY | MULTIPLEX,
                        options.timeout,
                    )
                    .await?;
                    client
                        .send(Message::SelectPane {
                            session,
                            window_id,
                            pane_id,
                        })
                        .await?;
                    match client.receive().await? {
                        Message::Ok => acknowledge(
                            options.json,
                            json!({"ok": true, "window_id": window_id, "pane_id": pane_id}),
                        ),
                        _ => Err(invalid("unexpected select-pane response")),
                    }
                }
                PaneCommand::Resize {
                    session,
                    pane_id,
                    share_milli,
                } => {
                    let mut client = Client::connect_with_timeout(
                        &target,
                        ANSI_DISPLAY | MULTIPLEX,
                        options.timeout,
                    )
                    .await?;
                    client
                        .send(Message::ResizeSplit {
                            session,
                            pane_id,
                            share_milli,
                        })
                        .await?;
                    match client.receive().await? {
                        Message::Ok => acknowledge(
                            options.json,
                            json!({"ok": true, "pane_id": pane_id, "share_milli": share_milli}),
                        ),
                        _ => Err(invalid("unexpected resize-split response")),
                    }
                }
                PaneCommand::Attach { pane_id } => {
                    if options.read_only {
                        return view(options, &target, AttachTarget::Pane(pane_id)).await;
                    }
                    let optional = tty_capabilities(options.exclusive);
                    let client = Client::connect_auto_negotiated(
                        &target,
                        ATTACH_CAPABILITIES | MULTIPLEX,
                        optional,
                        options.timeout,
                        state_dir,
                        auto_start,
                    )
                    .await?;
                    attach(
                        client,
                        &target,
                        AttachTarget::Pane(pane_id),
                        ATTACH_CAPABILITIES | MULTIPLEX,
                        optional,
                        None,
                    )
                    .await
                }
                PaneCommand::Send { pane_id, input } => {
                    let mut client = Client::connect_with_timeout(
                        &target,
                        ANSI_DISPLAY | AGENT_IO,
                        options.timeout,
                    )
                    .await?;
                    client
                        .send(Message::SendPaneInput { pane_id, input })
                        .await?;
                    match client.receive().await? {
                        Message::Ok => {
                            acknowledge(options.json, json!({"ok": true, "pane_id": pane_id}))
                        }
                        _ => Err(invalid("unexpected pane input response")),
                    }
                }
            }
        }
        Command::Clients => {
            let clients = control::list_clients(options.timeout).await?;
            if options.json {
                println!("{}", serde_json::to_string_pretty(&clients)?);
            } else {
                let mut out = io::stdout().lock();
                for c in clients {
                    writeln!(
                        out,
                        "{}\t{}\t{}\t{}",
                        c.id,
                        c.label.as_deref().unwrap_or("-"),
                        c.pid,
                        c.windows
                    )?;
                }
            }
            Ok(0)
        }
        Command::Action { name, args_json } => {
            let action = parse_cli_action(&name, args_json.as_deref())?;
            let client =
                control::resolve_client(options.client.as_deref(), options.timeout).await?;
            control::dispatch_to_client(&client, action, options.timeout).await?;
            if options.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "ok": true,
                        "client": client.id,
                        "action": name,
                    }))?
                );
            }
            Ok(0)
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
    let mut client = Client::connect_auto(
        target,
        ATTACH_CAPABILITIES,
        io_timeout,
        state_dir,
        auto_start,
    )
    .await?;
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
                    "lua": paths.lua_file(),
                    "state": paths.state,
                    "cache": paths.cache,
                    "runtime": socket,
                }))?
            );
        } else {
            println!(
                "config\t{}\nlua\t{}\nstate\t{}\ncache\t{}\nruntime\t{}",
                paths.config_file().display(),
                paths.lua_file().display(),
                paths.state.display(),
                paths.cache.display(),
                socket.display()
            );
        }
        return Ok(());
    }
    if let ["migrate", format, options @ ..] = args.as_slice() {
        return migrate_config(&paths, format.parse()?, options, json);
    }
    let existing = Config::load_json(&paths)?;
    let layer = Layer::load(&paths)?;
    match args.as_slice() {
        ["show"] => println!(
            "{}",
            serde_json::to_string_pretty(&layer.apply(&existing)?)?
        ),
        ["bindings" | "list-bindings"] => {
            let bindings = layer.apply(&existing)?.active_bindings(Some(&paths))?;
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
            layer.apply(&existing)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "valid": true,
                        "path": paths.config_file(),
                        "lua": paths.lua_file(),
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
            let config: Config = serde_json::from_value(value)?;
            layer.apply(&config)?;
            config.save(&paths, &existing)?;
            if json {
                write_json(&json!({"ok": true, "key": key}))?;
            }
        }
        ["import-theme", path] => {
            let mut config = existing.clone();
            let theme = Theme::import(Path::new(path))?;
            let name = theme.name.clone();
            config.custom_themes.push(theme);
            layer.apply(&config)?;
            config.save(&paths, &existing)?;
            if json {
                write_json(&json!({"ok": true, "theme": name}))?;
            }
        }
        ["export-theme", name, path] => {
            layer
                .apply(&existing)?
                .theme(name)
                .ok_or_else(|| invalid("unknown theme"))?
                .export(Path::new(path))?;
            if json {
                write_json(&json!({"ok": true, "theme": name, "path": path}))?;
            }
        }
        _ => {
            return Err(invalid(
                "unknown configuration command; see teatime config --help",
            ));
        }
    }
    Ok(())
}

fn migrate_config(paths: &Paths, source: Source, options: &[&str], json: bool) -> io::Result<()> {
    let mut dry_run = false;
    let mut file = None;
    let mut options = options.iter().copied();
    while let Some(option) = options.next() {
        match option {
            "--dry-run" if !dry_run => dry_run = true,
            "--file" if file.is_none() => {
                let path = options
                    .next()
                    .filter(|path| !path.starts_with("--"))
                    .ok_or_else(|| invalid("--file requires a path"))?;
                file = Some(PathBuf::from(path));
            }
            _ => return Err(invalid("expected --dry-run or --file PATH")),
        }
    }
    let file = file.or_else(|| source.discover()).ok_or_else(|| {
        invalid(format!(
            "no {source} configuration found; specify --file PATH"
        ))
    })?;
    let base = Config::load_json(paths)?;
    let migration = Migration::read(source, &file, &base)?;
    let effective = Layer::load(paths)?.apply(&migration.config)?;
    if !dry_run && migration.config != base {
        migration.config.save(paths, &base)?;
    }
    if json {
        #[derive(serde::Serialize)]
        struct MigrationOutput<'a> {
            dry_run: bool,
            migration: &'a Migration,
            effective_config: &'a Config,
        }
        let output = MigrationOutput {
            dry_run,
            migration: &migration,
            effective_config: &effective,
        };
        println!("{}", serde_json::to_string_pretty(&output)?);
    } else {
        for entry in &migration.entries {
            let status = entry.reason.as_deref().unwrap_or(if dry_run {
                "would migrate"
            } else {
                "migrated"
            });
            println!(
                "{}:{}\t{}\t{}",
                file.display(),
                entry.line,
                entry.directive.escape_debug(),
                status.escape_debug()
            );
        }
        let count = migration
            .entries
            .iter()
            .filter(|entry| entry.reason.is_none())
            .count();
        let skipped = migration.entries.len() - count;
        println!("{count} compatible, {skipped} skipped");
        if effective != migration.config {
            println!("init.lua overrides some values from config.json.");
        }
    }
    Ok(())
}

fn parse_cli_action(name: &str, args_json: Option<&str>) -> io::Result<Action> {
    let payload = match args_json {
        Some(raw) => {
            let args: serde_json::Value = serde_json::from_str(raw)
                .map_err(|e| invalid(format!("invalid action args JSON: {e}")))?;
            serde_json::json!({ "action": name, "args": args })
        }
        None => serde_json::json!({ "action": name }),
    };
    let action: Action = serde_json::from_value(payload)
        .map_err(|e| invalid(format!("invalid action '{name}': {e}")))?;
    action.validate()?;
    Ok(action)
}

fn layout_to_json(layout: &SessionLayout) -> serde_json::Value {
    serde_json::json!({
        "session": layout.session.to_string(),
        "active_window": layout.active_window,
        "windows": layout.windows.iter().map(|w| {
            serde_json::json!({
                "id": w.id,
                "title": w.title,
                "active_pane": w.active_pane,
                "root": layout_node_to_json(&w.root),
            })
        }).collect::<Vec<_>>(),
    })
}

fn layout_node_to_json(node: &LayoutNode) -> serde_json::Value {
    match node {
        LayoutNode::Leaf {
            pane_id,
            pid,
            attachments,
        } => serde_json::json!({
            "type": "pane",
            "pane_id": pane_id,
            "pid": pid,
            "attachments": attachments,
        }),
        LayoutNode::Split {
            axis,
            share_milli,
            first,
            second,
        } => serde_json::json!({
            "type": "split",
            "axis": match axis {
                SplitAxis::Horizontal => "horizontal",
                SplitAxis::Vertical => "vertical",
            },
            "share_milli": share_milli,
            "first": layout_node_to_json(first),
            "second": layout_node_to_json(second),
        }),
    }
}

fn print_layout(layout: &SessionLayout) -> io::Result<()> {
    let mut out = io::stdout().lock();
    writeln!(
        out,
        "session\t{}\tactive_window={}",
        layout.session, layout.active_window
    )?;
    for w in &layout.windows {
        let marker = if w.id == layout.active_window {
            "*"
        } else {
            " "
        };
        let title = if w.title.is_empty() {
            "-"
        } else {
            w.title.as_str()
        };
        writeln!(
            out,
            "{marker} window {} title={title} active_pane={}",
            w.id, w.active_pane
        )?;
        print_layout_node(&mut out, &w.root, 2)?;
    }
    Ok(())
}

fn print_layout_node(out: &mut impl Write, node: &LayoutNode, indent: usize) -> io::Result<()> {
    let pad = " ".repeat(indent);
    match node {
        LayoutNode::Leaf {
            pane_id,
            pid,
            attachments,
        } => writeln!(
            out,
            "{pad}pane {pane_id} pid={pid} attachments={attachments}"
        ),
        LayoutNode::Split {
            axis,
            share_milli,
            first,
            second,
        } => {
            let axis_name = match axis {
                SplitAxis::Horizontal => "horizontal",
                SplitAxis::Vertical => "vertical",
            };
            writeln!(out, "{pad}split {axis_name} share={share_milli}/1000")?;
            print_layout_node(out, first, indent + 2)?;
            print_layout_node(out, second, indent + 2)
        }
    }
}

fn tty_capabilities(exclusive: bool) -> u32 {
    EXTENDED_SGR | if exclusive { 0 } else { MULTI_ATTACH }
}

async fn view(
    options: &GlobalOptions,
    target: &Target,
    attachment: AttachTarget,
) -> io::Result<u8> {
    let required = ATTACH_CAPABILITIES | READ_ONLY | SCROLLBACK_PAGE;
    let optional = EXTENDED_SGR;
    let client = match options.owner_uid {
        Some(uid) => {
            Client::connect_pinned(
                require_local_target(target, "view")?,
                uid,
                required,
                optional,
                options.timeout,
            )
            .await?
        }
        None => Client::connect_negotiated(target, required, optional, options.timeout).await?,
    };
    attach(
        client,
        target,
        attachment,
        required,
        optional,
        options.owner_uid,
    )
    .await
}

async fn attach(
    mut client: Client,
    target: &Target,
    attachment: AttachTarget,
    required: u32,
    optional: u32,
    owner_uid: Option<u32>,
) -> io::Result<u8> {
    let mut tty = Tty::open()?;
    let mut resize = signal(SignalKind::window_change())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let mut hangup = signal(SignalKind::hangup())?;
    let mut quit = signal(SignalKind::quit())?;
    let io_timeout = client.timeout();
    let session = async {
        let mut initial = client.attach(&attachment, tty.size()?).await?;
        let identity = initial.identity;
        timeout(io_timeout, tty.enter()).await??;
        loop {
            let last_size = initial.size;
            let viewing = required & READ_ONLY != 0;
            let result = if viewing {
                viewer::present(&mut client, &tty, initial, &mut resize).await
            } else {
                present(&mut client, &tty, initial, &mut resize).await
            };
            if !result.as_ref().is_err_and(Reconnect::transport_lost)
                || (!viewing && target.local_path().is_some())
            {
                return result;
            }
            // Retire the broken channel before retrying. Unacknowledged input is discarded.
            drop(client);
            let mut reconnect = Reconnect::new(identity);
            reconnect.owner_uid = owner_uid;
            let banner = format!(
                "\x1b7\x1b[{};1H\x1b[0m\x1b[2KReconnecting to Teatime... (Ctrl-] to detach)\x1b8",
                last_size.rows()
            );
            timeout(io_timeout, tty.file.write_all(banner.as_bytes())).await??;
            let reattach = reconnect.attach(target, || tty.size(), required, optional, io_timeout);
            let mut discarded = [0; MAX_INPUT];
            let detach = async {
                loop {
                    let count = tty.file.read(&mut discarded).await?;
                    if count == 0 || discarded[..count].contains(&DETACH_KEY) {
                        return Ok(0);
                    }
                }
            };
            tokio::select! {
                biased;
                result = detach => return result,
                result = reattach => {
                    (client, initial) = result?;
                }
            }
        }
    };
    let result = tokio::select! {
        biased;
        _ = interrupt.recv() => Ok(130),
        _ = terminate.recv() => Ok(143),
        _ = hangup.recv() => Ok(129),
        _ = quit.recv() => Ok(131),
        result = session => result,
    };
    let restored = timeout(Duration::from_secs(1), tty.leave()).await;
    let status = result?;
    restored??;
    Ok(status)
}

async fn present(
    client: &mut Client,
    tty: &Tty,
    initial: Snapshot,
    resize: &mut Signal,
) -> io::Result<u8> {
    let io_timeout = client.timeout();
    let mut viewport = tty.size().map_err(io::Error::other)?;
    let mut visible = viewport == initial.requested;
    if visible {
        write_display(tty, &initial.ansi, io_timeout).await?;
    } else {
        client.send(Message::Resize(viewport)).await?;
    }
    let mut seq = 0u64;
    let mut response_deadline = None;
    let mut detach_deadline = None;
    let mut buffer = [0; MAX_INPUT];
    loop {
        tokio::select! {
            _ = resize.recv(), if detach_deadline.is_none() => {
                let latest = tty.size().map_err(io::Error::other)?;
                if latest != viewport {
                    viewport = latest;
                    visible = false;
                    client.send(Message::Resize(viewport)).await?;
                }
            }
            result = tty.file.read(&mut buffer), if detach_deadline.is_none() => {
                let count = result.map_err(io::Error::other)?;
                let key = buffer[..count].iter().position(|byte| *byte == DETACH_KEY);
                let input = &buffer[..key.unwrap_or(count)];
                if !input.is_empty()
                    && let Err(error) = client.send(Message::Input(input.to_vec())).await
                {
                    return if key.is_some() && Reconnect::transport_lost(&error) { Ok(0) } else { Err(error) };
                }
                if key.is_some() || count == 0 {
                    if let Err(error) = client.send(Message::Detach).await {
                        return if Reconnect::transport_lost(&error) { Ok(0) } else { Err(error) };
                    }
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
            } => match match message {
                Err(error) if detach_deadline.is_some() && Reconnect::transport_lost(&error) => return Ok(0),
                message => message?,
            } {
                Message::Ok if detach_deadline.is_some() => return Ok(0),
                Message::Snapshot { seq: next, size: drawn, ansi } if seq.checked_add(1) == Some(next) => {
                    response_deadline = None;
                    seq = next;
                    visible = if client.supports(MULTI_ATTACH) {
                        drawn.rows() <= viewport.rows() && drawn.cols() <= viewport.cols()
                    } else {
                        viewport == drawn
                    };
                    if visible && detach_deadline.is_none() {
                        write_display(tty, &ansi, io_timeout).await?;
                    }
                }
                Message::Update { seq: next, ansi } if seq.checked_add(1) == Some(next) => {
                    response_deadline = None;
                    seq = next;
                    if visible && detach_deadline.is_none() {
                        write_display(tty, &ansi, io_timeout).await?;
                    }
                }
                Message::Exit(status) => return Ok(u8::try_from(status).unwrap_or(1)),
                _ => return Err(invalid("unexpected display frame; reattach for a fresh snapshot")),
            }
        }
    }
}

async fn write_display(tty: &Tty, ansi: &str, io_timeout: Duration) -> io::Result<()> {
    timeout(io_timeout, tty.file.write_all(ansi.as_bytes()))
        .await
        .map_err(io::Error::other)?
        .map_err(io::Error::other)
}

pub(crate) fn strip_sgr(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some((before, after)) = rest.split_once('\x1b') {
        out.push_str(before);
        if let Some((_, tail)) = after.split_once('m') {
            rest = tail;
        } else {
            return out;
        }
    }
    out.push_str(rest);
    out
}
