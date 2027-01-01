use std::{env, ffi::OsString, io, os::fd::AsFd, path::PathBuf, time::Duration};

use teatime_protocol::{
    MAX_SCROLLBACK_LINES, MAX_SCROLLBACK_SLICE, MAX_SEARCH_MATCHES, MAX_SEARCH_QUERY, Name,
    PaneInput, PaneTarget, SplitAxis, invalid,
};
use teatime_unix::is_terminal;

use crate::client::IO_TIMEOUT;

const MIN_TIMEOUT: Duration = Duration::from_millis(100);
const MAX_TIMEOUT: Duration = Duration::from_secs(300);
const DEFAULT_LOG_LINES: usize = 100;
const MAX_LOG_LINES: usize = 10_000;

pub const MAIN_USAGE: &str = "Usage: teatime [OPTIONS] [COMMAND]

Commands:
  gui                       Open the native application (default)
  server [SUBCOMMAND]       Manage or run the headless session daemon
  new NAME                  Create a persistent shell
  list                      List sessions and shell PIDs
  attach [TARGET]           Attach to a session (NAME or HOST/NAME)
  connect HOST [SESSION]    Connect to a remote host and attach or create a shell
  rename OLD NEW            Rename a persistent session (OLD or HOST/OLD)
  kill TARGET               End and reap a session (NAME or HOST/NAME)
  history NAME [OPTIONS]    Read retained scrollback lines from a session or pane
  capture TARGET [OPTIONS] Capture plain live screen rows and optional scrollback
  search NAME QUERY [OPTS]  Search retained scrollback and live screen on the server
  session layout NAME       Inspect server-owned windows and pane tree for a session
  window [SUBCOMMAND]       Create or rename server-owned windows in a session
  pane [SUBCOMMAND]         Split, close, select or attach server-owned panes
  clients                   List running graphical clients with control IPC
  action NAME [ARGS_JSON]   Dispatch a typed action to a running client (-C/--client)
  remote [SUBCOMMAND]       Manage SSH and Tailscale hosts
  config [SUBCOMMAND]       Open settings or manage versioned configuration
  skill setup [OPTIONS]     Install or check Teatime skills for an agent
  proxy                     Relay wire frames over stdio to the local daemon

Global options:
  -S, --server TARGET       Target server by label, socket path, unix://, ssh:// or tailscale://
  -C, --client ID|LABEL     Target running graphical client for `action`
  --client-label LABEL      Assign a label to this graphical client instance
  --socket PATH             Local Unix socket path (alias for -S PATH)
  --autostart[=BOOL]        Start a missing local server automatically
  --no-autostart            Do not start a missing local server automatically
  --read-only               View a session or pane without input or PTY resize
  --exclusive               Request exclusive single-client attachment on attach
  --timeout DURATION        Connection/request timeout (e.g. 5s, 500ms; default: 8s)
  --color WHEN              Colorize output: auto, always, never (default: auto)
  -v, --verbose             Increase diagnostic verbosity (repeatable)
  --json                    Emit machine-readable JSON where supported
  --version                 Print the Teatime and wire protocol versions
  -h, --help                Show help for teatime or a subcommand

Press Ctrl-] inside a TTY attachment to detach.";

pub const SERVER_USAGE: &str = "Usage: teatime server [SUBCOMMAND] [OPTIONS]

Subcommands:
  run                       Run the headless daemon in the foreground (default)
  start                     Start a persistent background daemon
  stop                      Stop a running daemon gracefully
  status                    Show daemon liveness, PID, uptime and counts (exit 3 if stopped)
  logs [-n N] [-f]          Read or follow detached server logs
  install [--no-enable]     Install OS user service to start at login/boot
  uninstall [--no-disable]  Remove OS user service
  tailscale                 Manage local Tailscale SSH and node authentication

Run `teatime server <SUBCOMMAND> --help` for subcommand details.";

const SERVER_RUN_USAGE: &str =
    "Usage: teatime server run [--socket PATH | -S PATH] [--scrollback LINES] [--agent-capture SPEC] [--viewer SPEC] [-v] [--color WHEN]

Run the headless Teatime session daemon in the foreground.
  --scrollback LINES        Retained scrollback lines per pane (0–50000, default from config)
  --agent-capture SPEC      Allow capture only for UID:SESSION[,SESSION...]:/absolute/socket
  --viewer SPEC             Allow live viewing for UID:SESSION[,SESSION...]:/absolute/socket";

const SERVER_START_USAGE: &str =
    "Usage: teatime server start [--socket PATH | -S PATH] [--scrollback LINES] [--timeout DURATION] [--json]

Start a detached local Teatime daemon if one is not already listening.";

const SERVER_STOP_USAGE: &str =
    "Usage: teatime server stop [-S TARGET] [--timeout DURATION] [--json]

Request graceful shutdown of the targeted Teatime daemon and wait for completion.";

const SERVER_STATUS_USAGE: &str =
    "Usage: teatime server status [-S TARGET] [--timeout DURATION] [--json]

Query daemon status (PID, uptime, sessions, connections).
Exits 0 when running and 3 when stopped.";

const SERVER_LOGS_USAGE: &str = "Usage: teatime server logs [-n|--lines N] [-f|--follow]

Print recent detached server logs from $XDG_STATE_HOME/teatime/logs/server.log.
  -n, --lines N             Number of trailing lines to print (1–10000, default: 100)
  -f, --follow              Stream appended log lines until interrupted";

const SERVER_INSTALL_USAGE: &str =
    "Usage: teatime server install [--socket PATH] [--no-enable] [--json]

Install a user-level OS service (systemd --user on Linux, LaunchAgent on macOS).
  --no-enable               Write the service definition without enabling/starting it";

const SERVER_UNINSTALL_USAGE: &str = "Usage: teatime server uninstall [--no-disable] [--json]

Remove the user-level OS service definition.
  --no-disable              Remove the service definition without calling systemctl/launchctl";

const REMOTE_USAGE: &str = "Usage: teatime remote <SUBCOMMAND> [--json] [--timeout DURATION]

  add LABEL HOST                         Register an SSH or tailscale:// destination
  list                                   Show effective remote hosts
  remove LABEL                           Remove a host from config.json
  test HOST                              Verify the protocol connection to a host or label
  install HOST --yes [--binary PATH] [--enable-service]
                                         Install a verified Linux executable via SSH
                                         under ~/.local/bin/teatime on the remote host";

const TAILSCALE_USAGE: &str = "Usage: teatime server tailscale <status|enable|disable|auth>

  status                     Print local Tailscale node status
  enable                     Enable Tailscale SSH on this node
  disable                    Disable Tailscale SSH on this node
  auth                       Authenticate this node through the Tailscale CLI";

const GUI_USAGE: &str = "Usage: teatime gui [--socket PATH]

Restore the desktop for the selected local server, or open a new window
with a fresh shell in its running graphical client.";

const NEW_USAGE: &str =
    "Usage: teatime new NAME [-S TARGET] [--autostart | --no-autostart] [--timeout DURATION] [--json]

Create a new persistent named shell session on the targeted server.";

const LIST_USAGE: &str =
    "Usage: teatime list [-S TARGET] [--autostart | --no-autostart] [--timeout DURATION] [--json]

List active sessions and shell PIDs on the targeted server.";

const ATTACH_USAGE: &str = "Usage: teatime attach [--read-only] [NAME | HOST/NAME] [-S TARGET] [--autostart | --no-autostart] [--timeout DURATION]

Attach the current controlling terminal to a session.
  --read-only               Watch live output. Page Up/Down scroll, End returns to live.
  --owner-uid UID           Verify a separate owner with --read-only and --socket PATH.
Press Ctrl-] while attached to detach without terminating the shell.";

const CONNECT_USAGE: &str = "Usage: teatime connect HOST [SESSION] [--timeout DURATION]

Connect to a remote OpenSSH host (or configured remote label) and attach to SESSION.
If SESSION is omitted: attaches to the sole session, creates `main` when none exist,
or reports existing session names when multiple sessions are running.";

const RENAME_USAGE: &str =
    "Usage: teatime rename <OLD | HOST/OLD> <NEW> [-S TARGET] [--timeout DURATION] [--json]

Rename an active persistent session without interrupting attachments.";

const KILL_USAGE: &str =
    "Usage: teatime kill <NAME | HOST/NAME> [-S TARGET] [--timeout DURATION] [--json]

Terminate and reap a session and release its name.";

const HISTORY_USAGE: &str =
    "Usage: teatime history <SESSION | --pane ID> [OPTIONS] [-S TARGET] [--json]

Read retained scrollback rows above the live terminal viewport.
  --pane ID                 Target a specific server pane ID instead of a session name
  -n, --lines N             Number of rows to retrieve (1–512, default: 100)
  --offset N                Lines above the live screen to skip (default: 0)
  --ansi                    Preserve SGR ANSI styling sequences in output";

const CAPTURE_USAGE: &str =
    "Usage: teatime capture <SESSION | --pane ID> [OPTIONS] [-S TARGET] [--json]

Capture plain terminal rows, including text retained outside the viewport after a resize.
  --owner-uid UID           Verify a separate owner on an explicit --socket PATH (no autostart)
  --history                 Include retained scrollback before the live screen
  -n, --lines N             Maximum rows to retrieve (1–512, default: 100)
  --offset N                Skip this many rows from the bottom (default: 0)";

const SEARCH_USAGE: &str =
    "Usage: teatime search <SESSION | --pane ID> <QUERY> [OPTIONS] [-S TARGET] [--json]

Search retained scrollback and the live terminal screen on the server.
  --pane ID                 Target a specific server pane ID instead of a session name
  -s, --case-sensitive      Match case sensitively (default: case-insensitive)
  -E, --regex               Interpret QUERY as a regular expression
  -m, --max N               Maximum number of matches to return (1–1000, default: 100)";

const PROXY_USAGE: &str =
    "Usage: teatime proxy [--socket PATH] [--autostart | --no-autostart] [--timeout DURATION]

Bridge Teatime wire frames over stdin/stdout to the local daemon (used by OpenSSH transport).";

const CONFIG_USAGE: &str = "Usage: teatime config [SUBCOMMAND] [--json]

Subcommands:
  (none)                    Open graphical settings
  show                      Print the effective configuration as JSON
  validate                  Validate config.json and init.lua
  bindings, list-bindings    List active keybindings with action, arguments and source
  migrate SOURCE [--file PATH] [--dry-run]
                            Import tmux, Ghostty, or Herdr configuration
  paths                     Show XDG configuration, state, cache and runtime paths
  set KEY JSON              Update a setting, e.g. appearance.toolbar '\"left\"'
  import-theme FILE         Import a Teatime JSON theme
  export-theme NAME FILE    Export a named theme to JSON";

const SESSION_USAGE: &str = "Usage: teatime session layout NAME [-S TARGET] [--json]

Inspect server-owned windows and split pane topology for session NAME.";

const WINDOW_USAGE: &str = "Usage: teatime window <SUBCOMMAND> [ARGS] [-S TARGET] [--json]

Subcommands:
  new SESSION [TITLE]       Create a new window and PTY pane inside SESSION
  rename SESSION WIN TITLE  Rename a server-owned window";

const PANE_USAGE: &str = "Usage: teatime pane <SUBCOMMAND> [ARGS] [-S TARGET] [--json]

Subcommands:
  split SESSION PANE right|down   Split a server-owned pane horizontally or vertically
  close SESSION PANE              Terminate and reap a specific pane
  select SESSION WIN PANE         Select the active window and pane in SESSION
  resize SESSION PANE PERMILLE    Resize split proportion (150..=850 permille)
  attach PANE [--read-only]       Attach the current terminal directly to PANE
  send-key PANE KEY               Queue one named key for PANE (e.g. Enter or Ctrl-C)
  send-text PANE -- TEXT           Queue one literal UTF-8 line without Enter";

const SKILL_USAGE: &str = "Usage: teatime skill setup [--agent NAME] [--check] [--json]

  --agent NAME              Agent adapter: codex (default), claude, copilot, gemini, antigravity, cursor, opencode, agents
  --check                   Report installation status without writing (exit 3 if needed)";

const CLIENTS_USAGE: &str = "Usage: teatime clients [--json] [--timeout DURATION]

List running graphical Teatime clients exposing UID-verified control IPC.";

const ACTION_USAGE: &str =
    "Usage: teatime action <ACTION_NAME> [ARGS_JSON] [-C ID|LABEL] [--timeout DURATION] [--json]

Dispatch a typed action (e.g. `client.sidebar.toggle` or `pane.split '{\"direction\":\"right\"}'`)
to a running graphical Teatime client.";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ColorMode {
    #[default]
    Auto,
    Always,
    Never,
}

impl ColorMode {
    pub fn parse(value: &str) -> io::Result<Self> {
        match value {
            "auto" => Ok(Self::Auto),
            "always" => Ok(Self::Always),
            "never" => Ok(Self::Never),
            _ => Err(invalid("--color expects auto, always or never")),
        }
    }

    pub fn ansi_stderr(self) -> bool {
        match self {
            Self::Always => true,
            Self::Never => false,
            Self::Auto => env::var_os("NO_COLOR").is_none() && is_terminal(io::stderr().as_fd()),
        }
    }

    pub fn ansi_stdout(self) -> bool {
        match self {
            Self::Always => true,
            Self::Never => false,
            Self::Auto => env::var_os("NO_COLOR").is_none() && is_terminal(io::stdout().as_fd()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServerSpec {
    Socket(PathBuf),
    Server(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GlobalOptions {
    pub server: Option<ServerSpec>,
    pub client: Option<String>,
    pub client_label: Option<String>,
    pub autostart: Option<bool>,
    pub exclusive: bool,
    pub read_only: bool,
    pub owner_uid: Option<u32>,
    pub timeout: Duration,
    pub color: ColorMode,
    pub verbose: u8,
    pub json: bool,
}

impl Default for GlobalOptions {
    fn default() -> Self {
        Self {
            server: None,
            client: None,
            client_label: None,
            autostart: None,
            exclusive: false,
            read_only: false,
            owner_uid: None,
            timeout: IO_TIMEOUT,
            color: ColorMode::Auto,
            verbose: 0,
            json: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionCommand {
    Layout(Name),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WindowCommand {
    New {
        session: Name,
        title: String,
    },
    Rename {
        session: Name,
        window_id: u32,
        title: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PaneCommand {
    Split {
        session: Name,
        pane_id: u32,
        axis: SplitAxis,
    },
    Close {
        session: Name,
        pane_id: u32,
    },
    Select {
        session: Name,
        window_id: u32,
        pane_id: u32,
    },
    Resize {
        session: Name,
        pane_id: u32,
        share_milli: u16,
    },
    Attach {
        pane_id: u32,
    },
    Send {
        pane_id: u32,
        input: PaneInput,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TailscaleCommand {
    Status,
    Enable,
    Disable,
    Auth,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RemoteCommand {
    Add {
        label: String,
        host: String,
    },
    List,
    Remove(String),
    Test(String),
    Install {
        host: String,
        binary: Option<PathBuf>,
        confirmed: bool,
        enable_service: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServerCommand {
    Tailscale(TailscaleCommand),
    Run {
        scrollback: Option<u32>,
        grants: Box<teatimed::Grants>,
    },
    Start {
        scrollback: Option<u32>,
    },
    Stop,
    Status,
    Logs {
        lines: usize,
        follow: bool,
    },
    Install {
        enable: bool,
    },
    Uninstall {
        disable: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionTarget {
    Name(Name),
    Scoped { server: String, name: Name },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Version,
    Gui,
    Server(ServerCommand),
    Config(Vec<String>),
    SkillSetup {
        agent: String,
        check: bool,
    },
    Remote(RemoteCommand),
    New(Name),
    List,
    Attach(Option<SessionTarget>),
    Connect {
        server: String,
        session: Option<Name>,
    },
    Rename {
        target: SessionTarget,
        new_name: Name,
    },
    Kill(SessionTarget),
    History {
        target: PaneTarget,
        offset: u32,
        lines: u16,
        ansi: bool,
    },
    Capture {
        target: PaneTarget,
        offset: u32,
        lines: u16,
        history: bool,
    },
    Search {
        target: PaneTarget,
        query: String,
        case_sensitive: bool,
        regex: bool,
        max_matches: u16,
    },
    Session(SessionCommand),
    Window(WindowCommand),
    Pane(PaneCommand),
    Clients,
    Action {
        name: String,
        args_json: Option<String>,
    },
    Proxy,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ParseOutcome {
    Run(GlobalOptions, Command),
    Help(&'static str),
}

pub fn parse_env() -> io::Result<ParseOutcome> {
    parse(env::args_os().skip(1))
}

pub fn parse(args: impl IntoIterator<Item = OsString>) -> io::Result<ParseOutcome> {
    let mut options = GlobalOptions::default();
    let mut positionals: Vec<OsString> = Vec::new();
    let mut iter = args.into_iter().peekable();
    let mut help = false;
    let mut after_double_dash = false;

    // Extract global options flexibly anywhere on the command line, while keeping
    // subcommand-specific flags (like -n/-f/--lines/--follow/--no-enable/--no-disable)
    // in `positionals` for the relevant subcommand parser.
    while let Some(arg) = iter.next() {
        if after_double_dash {
            positionals.push(arg);
            continue;
        }
        let Some(text) = arg.to_str() else {
            positionals.push(arg);
            continue;
        };
        // For `config set <key> <json>` (index 3) and `action <name> <json>` (index 2),
        // keep a JSON literal verbatim while still allowing global `--...` flags afterward.
        let first_pos = positionals.first().and_then(|s| s.to_str());
        let is_json_slot = (first_pos == Some("config")
            && positionals.get(1).and_then(|s| s.to_str()) == Some("set")
            && positionals.len() == 3)
            || (first_pos == Some("action") && positionals.len() == 2);
        if is_json_slot && !text.starts_with("--") && text != "-h" {
            positionals.push(arg);
            continue;
        }
        match text {
            "--" => after_double_dash = true,
            "-h" | "--help" => help = true,
            "--json" => options.json = true,
            "--exclusive" => options.exclusive = true,
            "--read-only" => options.read_only = true,
            "--owner-uid" if options.owner_uid.is_none() => {
                let value = iter
                    .next()
                    .ok_or_else(|| invalid("--owner-uid requires a UID"))?;
                let uid = parse_u32_id(as_str(&value)?, "owner UID")?;
                if matches!(uid, 65534 | u32::MAX) || uid == teatime_unix::effective_uid() {
                    return Err(invalid("expected a separate daemon owner UID"));
                }
                options.owner_uid = Some(uid);
            }
            "--autostart" => options.autostart = Some(true),
            "--no-autostart" => options.autostart = Some(false),
            flag if flag.starts_with("--autostart=") => {
                options.autostart = Some(parse_bool(&flag["--autostart=".len()..])?);
            }
            "-C" | "--client" => {
                let value = iter
                    .next()
                    .and_then(|v| v.into_string().ok())
                    .filter(|v| !v.is_empty())
                    .ok_or_else(|| invalid("--client requires a client ID or label"))?;
                options.client = Some(value);
            }
            flag if flag.starts_with("--client=") => {
                let value = &flag["--client=".len()..];
                if value.is_empty() {
                    return Err(invalid("--client requires a client ID or label"));
                }
                options.client = Some(value.to_owned());
            }
            flag if flag.starts_with("-C") && flag.len() > 2 => {
                let value = flag[2..].strip_prefix('=').unwrap_or(&flag[2..]);
                if value.is_empty() {
                    return Err(invalid("-C requires a client ID or label"));
                }
                options.client = Some(value.to_owned());
            }
            "--client-label" => {
                let value = iter
                    .next()
                    .and_then(|v| v.into_string().ok())
                    .filter(|v| !v.is_empty())
                    .ok_or_else(|| invalid("--client-label requires a label"))?;
                options.client_label = Some(value);
            }
            flag if flag.starts_with("--client-label=") => {
                let value = &flag["--client-label=".len()..];
                if value.is_empty() {
                    return Err(invalid("--client-label requires a label"));
                }
                options.client_label = Some(value.to_owned());
            }
            "--socket" => {
                let value = iter
                    .next()
                    .ok_or_else(|| invalid("--socket requires a path"))?;
                set_server(
                    &mut options.server,
                    ServerSpec::Socket(PathBuf::from(value)),
                )?;
            }
            flag if flag.starts_with("--socket=") => {
                let value = &flag["--socket=".len()..];
                if value.is_empty() {
                    return Err(invalid("--socket requires a path"));
                }
                set_server(
                    &mut options.server,
                    ServerSpec::Socket(PathBuf::from(value)),
                )?;
            }
            "-S" | "--server" => {
                let value = iter
                    .next()
                    .and_then(|v| v.into_string().ok())
                    .filter(|v| !v.is_empty())
                    .ok_or_else(|| invalid("--server requires a label or address"))?;
                set_server(&mut options.server, ServerSpec::Server(value))?;
            }
            flag if flag.starts_with("--server=") => {
                let value = &flag["--server=".len()..];
                if value.is_empty() {
                    return Err(invalid("--server requires a label or address"));
                }
                set_server(&mut options.server, ServerSpec::Server(value.to_owned()))?;
            }
            flag if flag.starts_with("-S") && flag.len() > 2 => {
                let value = flag[2..].strip_prefix('=').unwrap_or(&flag[2..]);
                if value.is_empty() {
                    return Err(invalid("-S requires a label or address"));
                }
                set_server(&mut options.server, ServerSpec::Server(value.to_owned()))?;
            }
            "--timeout" => {
                let value = iter
                    .next()
                    .and_then(|v| v.into_string().ok())
                    .ok_or_else(|| invalid("--timeout requires a duration"))?;
                options.timeout = parse_duration(&value)?;
            }
            flag if flag.starts_with("--timeout=") => {
                options.timeout = parse_duration(&flag["--timeout=".len()..])?;
            }
            "--color" => {
                let value = iter
                    .next()
                    .and_then(|v| v.into_string().ok())
                    .ok_or_else(|| invalid("--color requires auto, always or never"))?;
                options.color = ColorMode::parse(&value)?;
            }
            flag if flag.starts_with("--color=") => {
                options.color = ColorMode::parse(&flag["--color=".len()..])?;
            }
            "--verbose" => options.verbose = options.verbose.saturating_add(1),
            flag if flag.starts_with("-v") && flag[1..].bytes().all(|b| b == b'v') => {
                let count = u8::try_from(flag.len() - 1).unwrap_or(u8::MAX);
                options.verbose = options.verbose.saturating_add(count);
            }
            _ => positionals.push(arg),
        }
    }

    let first = positionals.first().and_then(|s| s.to_str());
    if help {
        return Ok(ParseOutcome::Help(help_for(&positionals)));
    }

    let Some(cmd) = first else {
        if positionals.is_empty() {
            if options.read_only || options.owner_uid.is_some() {
                return Err(invalid(
                    "expected a read-only attachment or capture command",
                ));
            }
            if options.json {
                return Err(invalid("--json requires a non-interactive command"));
            }
            return Ok(ParseOutcome::Run(options, Command::Gui));
        }
        return Err(invalid("expected a command"));
    };

    let rest = &positionals[1..];
    let command = match cmd {
        "gui" => {
            expect_empty(rest)?;
            Command::Gui
        }
        "server" => Command::Server(parse_server(rest)?),
        "remote" => Command::Remote(parse_remote(rest)?),
        "skill" => parse_skill_setup(rest)?,
        "--version" => {
            expect_empty(rest)?;
            Command::Version
        }

        "new" => {
            let name = take_one_str(rest, "expected a session name")?.parse()?;
            Command::New(name)
        }
        "list" => {
            expect_empty(rest)?;
            Command::List
        }
        "attach" => {
            let target = match rest {
                [] => None,
                [arg] => {
                    Some(parse_session_target(arg.to_str().ok_or_else(|| {
                        invalid("expected a UTF-8 session target")
                    })?)?)
                }
                _ => return Err(invalid("unexpected arguments")),
            };
            Command::Attach(target)
        }
        "connect" => match rest {
            [host] => Command::Connect {
                server: host
                    .to_str()
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| invalid("expected a remote host or label"))?
                    .to_owned(),
                session: None,
            },
            [host, session] => Command::Connect {
                server: host
                    .to_str()
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| invalid("expected a remote host or label"))?
                    .to_owned(),
                session: Some(
                    session
                        .to_str()
                        .ok_or_else(|| invalid("expected a session name"))?
                        .parse()?,
                ),
            },
            [] => return Err(invalid("connect requires a remote host or label")),
            _ => return Err(invalid("unexpected arguments")),
        },
        "rename" => match rest {
            [old, new] => {
                let target = parse_session_target(
                    old.to_str()
                        .ok_or_else(|| invalid("expected a UTF-8 session target"))?,
                )?;
                let new_name = new
                    .to_str()
                    .ok_or_else(|| invalid("expected a UTF-8 session name"))?
                    .parse()?;
                Command::Rename { target, new_name }
            }
            _ => return Err(invalid("rename requires OLD and NEW session names")),
        },
        "kill" => {
            let arg = take_one_str(rest, "expected a session name")?;
            Command::Kill(parse_session_target(arg)?)
        }
        "history" | "capture" => parse_rows_cmd(cmd, rest)?,
        "search" => parse_search_cmd(rest)?,
        "session" => Command::Session(parse_session_cmd(rest)?),
        "window" => Command::Window(parse_window_cmd(rest)?),
        "pane" => Command::Pane(parse_pane_cmd(rest)?),
        "clients" => {
            expect_empty(rest)?;
            Command::Clients
        }
        "action" => match rest {
            [name] => Command::Action {
                name: name
                    .to_str()
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| invalid("expected an action name"))?
                    .to_owned(),
                args_json: None,
            },
            [name, args] => Command::Action {
                name: name
                    .to_str()
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| invalid("expected an action name"))?
                    .to_owned(),
                args_json: Some(
                    args.to_str()
                        .ok_or_else(|| invalid("expected UTF-8 action arguments"))?
                        .to_owned(),
                ),
            },
            [] => return Err(invalid("action requires an action name")),
            _ => return Err(invalid("unexpected arguments")),
        },
        "proxy" => {
            expect_empty(rest)?;
            Command::Proxy
        }
        "config" => {
            let args = rest
                .iter()
                .map(|arg| {
                    arg.to_str()
                        .map(ToOwned::to_owned)
                        .ok_or_else(|| invalid("expected UTF-8 configuration arguments"))
                })
                .collect::<io::Result<Vec<_>>>()?;
            Command::Config(args)
        }
        _ => return Err(invalid("expected a command")),
    };

    if options.read_only
        && (options.exclusive
            || options.autostart == Some(true)
            || !matches!(
                command,
                Command::Attach(Some(_)) | Command::Pane(PaneCommand::Attach { .. })
            ))
    {
        return Err(invalid(
            "--read-only requires attach NAME or pane attach ID without --exclusive or --autostart",
        ));
    }
    if options.owner_uid.is_some()
        && ((!options.read_only && !matches!(command, Command::Capture { .. }))
            || !matches!(&options.server, Some(ServerSpec::Socket(path)) if path.is_absolute())
            || options.autostart == Some(true))
    {
        return Err(invalid(
            "--owner-uid requires capture or a read-only attachment with an absolute --socket path and forbids autostart",
        ));
    }
    if options.json
        && (matches!(
            command,
            Command::Gui
                | Command::Attach(_)
                | Command::Connect { .. }
                | Command::Pane(PaneCommand::Attach { .. })
        ) || matches!(&command, Command::Config(args) if args.is_empty()))
    {
        return Err(invalid("--json requires a non-interactive command"));
    }
    Ok(ParseOutcome::Run(options, command))
}

fn help_for(positionals: &[OsString]) -> &'static str {
    match positionals.first().and_then(|s| s.to_str()) {
        None => MAIN_USAGE,
        Some("gui") => GUI_USAGE,
        Some("new") => NEW_USAGE,
        Some("list") => LIST_USAGE,
        Some("attach") => ATTACH_USAGE,
        Some("connect") => CONNECT_USAGE,
        Some("rename") => RENAME_USAGE,
        Some("kill") => KILL_USAGE,
        Some("history") => HISTORY_USAGE,
        Some("capture") => CAPTURE_USAGE,
        Some("search") => SEARCH_USAGE,
        Some("session") => SESSION_USAGE,
        Some("window") => WINDOW_USAGE,
        Some("pane") => PANE_USAGE,
        Some("clients") => CLIENTS_USAGE,
        Some("action") => ACTION_USAGE,
        Some("proxy") => PROXY_USAGE,
        Some("config") => CONFIG_USAGE,
        Some("remote") => REMOTE_USAGE,
        Some("skill") => SKILL_USAGE,
        Some("server") => match positionals.get(1).and_then(|s| s.to_str()) {
            None => SERVER_USAGE,
            Some("run") => SERVER_RUN_USAGE,
            Some("start") => SERVER_START_USAGE,
            Some("stop") => SERVER_STOP_USAGE,
            Some("status") => SERVER_STATUS_USAGE,
            Some("logs") => SERVER_LOGS_USAGE,
            Some("install") => SERVER_INSTALL_USAGE,
            Some("uninstall") => SERVER_UNINSTALL_USAGE,
            Some("tailscale") => TAILSCALE_USAGE,
            Some(_) => SERVER_USAGE,
        },
        Some(_) => MAIN_USAGE,
    }
}

fn parse_rows_cmd(command: &str, args: &[OsString]) -> io::Result<Command> {
    let mut pane_id: Option<u32> = None;
    let mut session: Option<Name> = None;
    let mut lines: u16 = 100;
    let mut offset: u32 = 0;
    let mut ansi = false;
    let mut history = false;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let text = as_str(arg)?;
        match text {
            "--ansi" if command == "history" => ansi = true,
            "--history" if command == "capture" => history = true,
            "--pane" => {
                let value = iter
                    .next()
                    .ok_or_else(|| invalid("--pane requires a pane ID"))?;
                pane_id = Some(parse_u32_id(as_str(value)?, "pane ID")?);
            }
            flag if flag.starts_with("--pane=") => {
                pane_id = Some(parse_u32_id(&flag["--pane=".len()..], "pane ID")?);
            }
            "-n" | "--lines" => {
                let value = iter
                    .next()
                    .ok_or_else(|| invalid("--lines requires a row count"))?;
                lines = parse_slice_lines(as_str(value)?)?;
            }
            flag if flag.starts_with("--lines=") => {
                lines = parse_slice_lines(&flag["--lines=".len()..])?;
            }
            flag if flag.starts_with("-n") && flag.len() > 2 => {
                lines = parse_slice_lines(&flag[2..])?;
            }
            "--offset" => {
                let value = iter
                    .next()
                    .ok_or_else(|| invalid("--offset requires a non-negative integer"))?;
                offset = as_str(value)?
                    .parse::<u32>()
                    .map_err(|_| invalid("--offset expects a non-negative integer"))?;
            }
            flag if flag.starts_with("--offset=") => {
                offset = flag["--offset=".len()..]
                    .parse::<u32>()
                    .map_err(|_| invalid("--offset expects a non-negative integer"))?;
            }
            flag if flag.starts_with('-') => {
                return Err(invalid(format!("unknown option for `{command}`")));
            }
            name => {
                if session.is_some() {
                    return Err(invalid(format!("unexpected arguments for `{command}`")));
                }
                session = Some(name.parse()?);
            }
        }
    }
    let target = match (session, pane_id) {
        (Some(name), None) => PaneTarget::Session(name),
        (None, Some(id)) => PaneTarget::Pane(id),
        (Some(_), Some(_)) => {
            return Err(invalid(
                "specify either a session name or --pane ID, not both",
            ));
        }
        (None, None) => {
            return Err(invalid(format!(
                "{command} requires a session name or --pane ID"
            )));
        }
    };
    Ok(if command == "history" {
        Command::History {
            target,
            offset,
            lines,
            ansi,
        }
    } else {
        Command::Capture {
            target,
            offset,
            lines,
            history,
        }
    })
}

fn parse_search_cmd(args: &[OsString]) -> io::Result<Command> {
    let mut pane_id: Option<u32> = None;
    let mut positionals: Vec<&str> = Vec::new();
    let mut case_sensitive = false;
    let mut regex = false;
    let mut max_matches: u16 = 100;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let text = as_str(arg)?;
        match text {
            "-s" | "--case-sensitive" => case_sensitive = true,
            "-i" | "--ignore-case" => case_sensitive = false,
            "-E" | "--regex" => regex = true,
            "--pane" => {
                let value = iter
                    .next()
                    .ok_or_else(|| invalid("--pane requires a pane ID"))?;
                pane_id = Some(parse_u32_id(as_str(value)?, "pane ID")?);
            }
            flag if flag.starts_with("--pane=") => {
                pane_id = Some(parse_u32_id(&flag["--pane=".len()..], "pane ID")?);
            }
            "-m" | "--max" => {
                let value = iter
                    .next()
                    .ok_or_else(|| invalid("--max requires a match count"))?;
                max_matches = parse_max_matches(as_str(value)?)?;
            }
            flag if flag.starts_with("--max=") => {
                max_matches = parse_max_matches(&flag["--max=".len()..])?;
            }
            flag if flag.starts_with('-') && positionals.is_empty() && pane_id.is_none() => {
                return Err(invalid("unknown option for `search`"));
            }
            value => positionals.push(value),
        }
    }
    let (target, query) = match (pane_id, positionals.as_slice()) {
        (Some(id), [query]) => (PaneTarget::Pane(id), (*query).to_owned()),
        (None, [session, query]) => (PaneTarget::Session(session.parse()?), (*query).to_owned()),
        _ => {
            return Err(invalid(
                "usage: teatime search <SESSION | --pane ID> <QUERY> [-s] [-E] [-m N]",
            ));
        }
    };
    if query.is_empty() || query.len() > MAX_SEARCH_QUERY {
        return Err(invalid(format!(
            "search query must be 1–{MAX_SEARCH_QUERY} UTF-8 bytes"
        )));
    }
    Ok(Command::Search {
        target,
        query,
        case_sensitive,
        regex,
        max_matches,
    })
}

fn parse_slice_lines(text: &str) -> io::Result<u16> {
    let count = text.parse::<u16>().map_err(|_| {
        invalid(format!(
            "--lines expects an integer between 1 and {MAX_SCROLLBACK_SLICE}"
        ))
    })?;
    if !(1..=MAX_SCROLLBACK_SLICE).contains(&count) {
        return Err(invalid(format!(
            "--lines expects an integer between 1 and {MAX_SCROLLBACK_SLICE}"
        )));
    }
    Ok(count)
}

fn parse_max_matches(text: &str) -> io::Result<u16> {
    let count = text.parse::<u16>().map_err(|_| {
        invalid(format!(
            "--max expects an integer between 1 and {MAX_SEARCH_MATCHES}"
        ))
    })?;
    if !(1..=MAX_SEARCH_MATCHES).contains(&count) {
        return Err(invalid(format!(
            "--max expects an integer between 1 and {MAX_SEARCH_MATCHES}"
        )));
    }
    Ok(count)
}

fn parse_server_launch(args: &[OsString], sub: &str) -> io::Result<ServerCommand> {
    let mut grants = Box::<teatimed::Grants>::default();
    let mut scrollback = None;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let text = as_str(arg)?;
        match text {
            "--agent-capture" | "--viewer" if sub == "run" => {
                let spec = iter.next().ok_or_else(|| invalid("missing grant"))?;
                grants.add(text, as_str(spec)?)?;
            }
            "--scrollback" => {
                let value = iter
                    .next()
                    .ok_or_else(|| invalid("--scrollback requires a line count"))?;
                scrollback = Some(parse_scrollback_lines(as_str(value)?)?);
            }
            flag if flag.starts_with("--scrollback=") => {
                scrollback = Some(parse_scrollback_lines(&flag["--scrollback=".len()..])?);
            }
            _ => return Err(invalid(format!("unknown option for `server {sub}`"))),
        }
    }
    Ok(if sub == "run" {
        ServerCommand::Run { scrollback, grants }
    } else {
        ServerCommand::Start { scrollback }
    })
}

fn parse_scrollback_lines(text: &str) -> io::Result<u32> {
    let count = text.parse::<u32>().map_err(|_| {
        invalid(format!(
            "--scrollback expects an integer between 0 and {MAX_SCROLLBACK_LINES}"
        ))
    })?;
    if count > MAX_SCROLLBACK_LINES {
        return Err(invalid(format!(
            "--scrollback expects an integer between 0 and {MAX_SCROLLBACK_LINES}"
        )));
    }
    Ok(count)
}

fn parse_session_cmd(args: &[OsString]) -> io::Result<SessionCommand> {
    match args {
        [sub, name] if sub.to_str() == Some("layout") => {
            let name = name
                .to_str()
                .ok_or_else(|| invalid("expected a session name"))?
                .parse()?;
            Ok(SessionCommand::Layout(name))
        }
        _ => Err(invalid("expected `session layout <NAME>`")),
    }
}

fn parse_window_cmd(args: &[OsString]) -> io::Result<WindowCommand> {
    let sub = args
        .first()
        .and_then(|s| s.to_str())
        .ok_or_else(|| invalid("expected a window subcommand (new, rename)"))?;
    match (sub, &args[1..]) {
        ("new", [session]) => Ok(WindowCommand::New {
            session: as_str(session)?.parse()?,
            title: String::new(),
        }),
        ("new", [session, title]) => Ok(WindowCommand::New {
            session: as_str(session)?.parse()?,
            title: as_str(title)?.to_owned(),
        }),
        ("rename", [session, window_id, title]) => Ok(WindowCommand::Rename {
            session: as_str(session)?.parse()?,
            window_id: parse_u32_id(as_str(window_id)?, "window ID")?,
            title: as_str(title)?.to_owned(),
        }),
        _ => Err(invalid(
            "invalid window command; see `teatime window --help`",
        )),
    }
}

fn parse_pane_cmd(args: &[OsString]) -> io::Result<PaneCommand> {
    let sub = args
        .first()
        .and_then(|s| s.to_str())
        .ok_or_else(|| invalid("expected a pane subcommand; see `teatime pane --help`"))?;
    match (sub, &args[1..]) {
        ("split", [session, pane_id, dir]) => {
            let axis = match as_str(dir)? {
                "right" | "horizontal" | "h" => SplitAxis::Horizontal,
                "down" | "vertical" | "v" => SplitAxis::Vertical,
                _ => return Err(invalid("split direction must be `right` or `down`")),
            };
            Ok(PaneCommand::Split {
                session: as_str(session)?.parse()?,
                pane_id: parse_u32_id(as_str(pane_id)?, "pane ID")?,
                axis,
            })
        }
        ("close", [session, pane_id]) => Ok(PaneCommand::Close {
            session: as_str(session)?.parse()?,
            pane_id: parse_u32_id(as_str(pane_id)?, "pane ID")?,
        }),
        ("select", [session, window_id, pane_id]) => Ok(PaneCommand::Select {
            session: as_str(session)?.parse()?,
            window_id: parse_u32_id(as_str(window_id)?, "window ID")?,
            pane_id: parse_u32_id(as_str(pane_id)?, "pane ID")?,
        }),
        ("resize", [session, pane_id, share]) => {
            let share_milli = as_str(share)?
                .parse::<u16>()
                .map_err(|_| invalid("share must be an integer between 150 and 850"))?;
            if !(150..=850).contains(&share_milli) {
                return Err(invalid("share must be between 150 and 850 permille"));
            }
            Ok(PaneCommand::Resize {
                session: as_str(session)?.parse()?,
                pane_id: parse_u32_id(as_str(pane_id)?, "pane ID")?,
                share_milli,
            })
        }
        ("attach", [pane_id]) => Ok(PaneCommand::Attach {
            pane_id: parse_u32_id(as_str(pane_id)?, "pane ID")?,
        }),
        ("send-key" | "send-text", [pane_id, value]) => {
            let input = if sub == "send-key" {
                PaneInput::Key(as_str(value)?.to_ascii_lowercase())
            } else {
                PaneInput::Text(as_str(value)?.to_owned())
            };
            input.validate()?;
            Ok(PaneCommand::Send {
                pane_id: parse_u32_id(as_str(pane_id)?, "pane ID")?,
                input,
            })
        }
        _ => Err(invalid("invalid pane command; see `teatime pane --help`")),
    }
}

fn parse_skill_setup(args: &[OsString]) -> io::Result<Command> {
    let Some((sub, args)) = args.split_first() else {
        return Err(invalid("expected `skill setup`"));
    };
    if sub != "setup" {
        return Err(invalid("expected `skill setup`"));
    }
    let mut iter = args.iter();
    let mut agent = None;
    let mut check = false;
    while let Some(arg) = iter.next() {
        let value = match as_str(arg)? {
            "--check" => {
                check = true;
                continue;
            }
            "--agent" => as_str(
                iter.next()
                    .ok_or_else(|| invalid("--agent requires a name"))?,
            )?,
            flag if flag.starts_with("--agent=") => &flag["--agent=".len()..],
            _ => return Err(invalid("unexpected argument for `skill setup`")),
        };
        if value.is_empty() || agent.replace(value).is_some() {
            return Err(invalid("specify one agent name"));
        }
    }
    Ok(Command::SkillSetup {
        agent: agent.unwrap_or("codex").to_owned(),
        check,
    })
}

fn as_str(arg: &OsString) -> io::Result<&str> {
    arg.to_str()
        .ok_or_else(|| invalid("expected UTF-8 argument"))
}

fn parse_u32_id(text: &str, label: &str) -> io::Result<u32> {
    let id = text
        .parse::<u32>()
        .map_err(|_| invalid(format!("{label} must be a positive integer")))?;
    if id == 0 {
        return Err(invalid(format!("{label} must be a positive integer")));
    }
    Ok(id)
}

fn parse_remote(args: &[OsString]) -> io::Result<RemoteCommand> {
    let bad_usage = || {
        invalid("expected remote add, list, remove, test, or install; see teatime remote --help")
    };
    let [command, rest @ ..] = args else {
        return Err(bad_usage());
    };
    match command.to_str() {
        Some("add") => {
            let [label, host] = rest else {
                return Err(bad_usage());
            };
            let label = label.to_str().ok_or_else(bad_usage)?.to_owned();
            let host = host.to_str().ok_or_else(bad_usage)?.to_owned();
            Ok(RemoteCommand::Add { label, host })
        }
        Some("list") if rest.is_empty() => Ok(RemoteCommand::List),
        Some("remove") => Ok(RemoteCommand::Remove(
            take_one_str(rest, "expected a remote label")?.into(),
        )),
        Some("test") => Ok(RemoteCommand::Test(
            take_one_str(rest, "expected a remote host or label")?.into(),
        )),
        Some("install") => {
            let Some((host, rest)) = rest.split_first() else {
                return Err(bad_usage());
            };
            let host = host.to_str().ok_or_else(bad_usage)?.to_owned();
            let mut binary = None;
            let mut confirmed = false;
            let mut enable_service = false;
            let mut options = rest.iter();
            while let Some(option) = options.next() {
                match option.to_str() {
                    Some("--yes") if !confirmed => confirmed = true,
                    Some("--enable-service") if !enable_service => enable_service = true,
                    Some("--binary") if binary.is_none() => {
                        binary = Some(PathBuf::from(
                            options
                                .next()
                                .ok_or_else(|| invalid("--binary requires a path"))?,
                        ));
                    }
                    _ => return Err(bad_usage()),
                }
            }
            Ok(RemoteCommand::Install {
                host,
                binary,
                confirmed,
                enable_service,
            })
        }
        _ => Err(bad_usage()),
    }
}

fn parse_server(args: &[OsString]) -> io::Result<ServerCommand> {
    let Some(first) = args.first() else {
        return Ok(ServerCommand::Run {
            scrollback: None,
            grants: Default::default(),
        });
    };
    let rest = &args[1..];
    match first.to_str() {
        Some(sub @ ("run" | "start")) => parse_server_launch(rest, sub),
        Some("stop") => {
            expect_empty(rest)?;
            Ok(ServerCommand::Stop)
        }
        Some("status") => {
            expect_empty(rest)?;
            Ok(ServerCommand::Status)
        }
        Some("logs") => parse_logs(rest),
        Some("tailscale") => {
            let action = match rest {
                [arg] => match arg.to_str() {
                    Some("status") => TailscaleCommand::Status,
                    Some("enable") => TailscaleCommand::Enable,
                    Some("disable") => TailscaleCommand::Disable,
                    Some("auth") => TailscaleCommand::Auth,
                    _ => {
                        return Err(invalid(
                            "expected tailscale status, enable, disable, or auth",
                        ));
                    }
                },
                [] => TailscaleCommand::Status,
                _ => {
                    return Err(invalid(
                        "expected tailscale status, enable, disable, or auth",
                    ));
                }
            };
            Ok(ServerCommand::Tailscale(action))
        }

        Some("install") => {
            let mut enable = true;
            for arg in rest {
                match arg.to_str() {
                    Some("--no-enable") => enable = false,
                    _ => return Err(invalid("unknown option for `server install`")),
                }
            }
            Ok(ServerCommand::Install { enable })
        }
        Some("uninstall") => {
            let mut disable = true;
            for arg in rest {
                match arg.to_str() {
                    Some("--no-disable" | "--no-enable") => disable = false,
                    _ => return Err(invalid("unknown option for `server uninstall`")),
                }
            }
            Ok(ServerCommand::Uninstall { disable })
        }
        _ => Err(invalid(
            "unknown server subcommand; expected run, start, stop, status, logs, install, uninstall, or tailscale",
        )),
    }
}

fn parse_logs(args: &[OsString]) -> io::Result<ServerCommand> {
    let mut lines = DEFAULT_LOG_LINES;
    let mut follow = false;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.to_str() {
            Some("-f" | "--follow") => follow = true,
            Some("-n" | "--lines") => {
                let value = iter
                    .next()
                    .and_then(|s| s.to_str())
                    .ok_or_else(|| invalid("--lines requires a line count"))?;
                lines = parse_line_count(value)?;
            }
            Some(flag) if flag.starts_with("--lines=") => {
                lines = parse_line_count(&flag["--lines=".len()..])?;
            }
            Some(flag) if flag.starts_with("-n") && flag.len() > 2 => {
                lines = parse_line_count(&flag[2..])?;
            }
            _ => return Err(invalid("unknown option for `server logs`")),
        }
    }
    Ok(ServerCommand::Logs { lines, follow })
}

fn parse_line_count(text: &str) -> io::Result<usize> {
    let count = text
        .parse::<usize>()
        .map_err(|_| invalid("--lines expects an integer between 1 and 10000"))?;
    if !(1..=MAX_LOG_LINES).contains(&count) {
        return Err(invalid("--lines expects an integer between 1 and 10000"));
    }
    Ok(count)
}

fn parse_session_target(text: &str) -> io::Result<SessionTarget> {
    if let Some((server, name)) = text.rsplit_once('/') {
        if server.is_empty()
            || (server.contains('/') && !crate::config::valid_remote_endpoint(server))
        {
            return Err(invalid(
                "expected NAME or HOST/NAME (session names cannot contain '/')",
            ));
        }
        Ok(SessionTarget::Scoped {
            server: server.to_owned(),
            name: name.parse()?,
        })
    } else {
        Ok(SessionTarget::Name(text.parse()?))
    }
}

fn set_server(slot: &mut Option<ServerSpec>, spec: ServerSpec) -> io::Result<()> {
    if slot.is_some() {
        return Err(invalid("specify only one of --socket or -S/--server"));
    }
    *slot = Some(spec);
    Ok(())
}

fn expect_empty(rest: &[OsString]) -> io::Result<()> {
    if rest.is_empty() {
        Ok(())
    } else {
        Err(invalid("unexpected arguments"))
    }
}

fn take_one_str<'a>(rest: &'a [OsString], missing: &str) -> io::Result<&'a str> {
    match rest {
        [arg] => arg.to_str().ok_or_else(|| invalid(missing)),
        [] => Err(invalid(missing)),
        _ => Err(invalid("unexpected arguments")),
    }
}

fn parse_bool(text: &str) -> io::Result<bool> {
    match text {
        "true" | "1" | "yes" => Ok(true),
        "false" | "0" | "no" => Ok(false),
        _ => Err(invalid("--autostart expects true or false")),
    }
}

pub fn parse_duration(text: &str) -> io::Result<Duration> {
    let text = text.trim();
    if text.is_empty() {
        return Err(invalid("--timeout requires a positive duration"));
    }
    let duration = if let Some(ms) = text.strip_suffix("ms") {
        let value = ms
            .parse::<u64>()
            .map_err(|_| invalid("invalid millisecond duration"))?;
        Duration::from_millis(value)
    } else if let Some(secs) = text.strip_suffix('s') {
        let value = secs
            .parse::<u64>()
            .map_err(|_| invalid("invalid second duration"))?;
        Duration::from_secs(value)
    } else if let Some(mins) = text.strip_suffix('m') {
        let value = mins
            .parse::<u64>()
            .map_err(|_| invalid("invalid minute duration"))?;
        value
            .checked_mul(60)
            .map(Duration::from_secs)
            .ok_or_else(|| invalid("duration overflow"))?
    } else {
        let value = text
            .parse::<u64>()
            .map_err(|_| invalid("invalid duration; use e.g. 5s, 500ms or 10"))?;
        Duration::from_secs(value)
    };
    if duration < MIN_TIMEOUT || duration > MAX_TIMEOUT {
        return Err(invalid("--timeout must be between 100ms and 300s"));
    }
    Ok(duration)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_strs(args: &[&str]) -> io::Result<ParseOutcome> {
        parse(args.iter().map(OsString::from))
    }

    #[test]
    fn read_only_requires_an_explicit_attachment_and_no_owner_operations() {
        for args in [
            &["attach", "--read-only", "dev"][..],
            &["--read-only", "pane", "attach", "7"],
            &["attach", "host/dev", "--read-only"],
        ] {
            assert!(matches!(
                parse_strs(args).unwrap(),
                ParseOutcome::Run(
                    GlobalOptions {
                        read_only: true,
                        ..
                    },
                    _
                )
            ));
        }
        for args in [
            &["--read-only"][..],
            &["attach", "--read-only"],
            &["attach", "dev", "--read-only", "--exclusive"],
            &["attach", "dev", "--read-only", "--autostart"],
            &["connect", "host", "--read-only"],
            &["pane", "send-key", "7", "enter", "--read-only"],
            &["--socket", "/sock", "attach", "dev", "--owner-uid", "10001"],
        ] {
            assert!(parse_strs(args).is_err(), "{args:?}");
        }
    }

    #[test]
    fn capture_grants_and_foreign_owner_checks_require_explicit_local_options() {
        let uid = if teatime_unix::effective_uid() == 10002 {
            "10003"
        } else {
            "10002"
        };
        let spec = format!("{uid}:work,build:/run/agent.sock");
        assert!(matches!(
            parse_strs(&["server", "run", "--agent-capture", &spec]).unwrap(),
            ParseOutcome::Run(
                _,
                Command::Server(ServerCommand::Run { grants, .. })
            ) if grants.agent.is_some()
        ));
        assert!(matches!(
            parse_strs(&[
                "--socket",
                "/run/agent.sock",
                "capture",
                "work",
                "--owner-uid",
                uid
            ])
            .unwrap(),
            ParseOutcome::Run(
                GlobalOptions {
                    owner_uid: Some(_),
                    ..
                },
                Command::Capture { .. }
            )
        ));
        for args in [
            &["server", "start", "--agent-capture", &spec][..],
            &[
                "server",
                "run",
                "--agent-capture",
                &spec,
                "--agent-capture",
                &spec,
            ],
            &["capture", "work", "--owner-uid", uid],
            &["-S", "ssh://example", "capture", "work", "--owner-uid", uid],
            &[
                "--socket",
                "/sock",
                "capture",
                "work",
                "--owner-uid",
                uid,
                "--autostart",
            ],
            &["--socket", "/sock", "capture", "work", "--owner-uid", "0"],
            &["--socket", "/sock", "history", "work", "--owner-uid", uid],
        ] {
            assert!(parse_strs(args).is_err(), "{args:?}");
        }
    }

    #[test]
    fn parses_global_flags_before_and_after_subcommands() {
        let ParseOutcome::Run(opts, cmd) =
            parse_strs(&["-vv", "-S", "prod", "list", "--json", "--timeout", "1500ms"]).unwrap()
        else {
            panic!("expected Run");
        };
        assert_eq!(opts.verbose, 2);
        assert_eq!(opts.server, Some(ServerSpec::Server("prod".into())));
        assert_eq!(opts.timeout, Duration::from_millis(1500));
        assert!(opts.json);
        assert_eq!(cmd, Command::List);

        let ParseOutcome::Run(opts, cmd) = parse_strs(&[
            "server",
            "logs",
            "-n",
            "25",
            "-f",
            "--no-autostart",
            "--color=never",
        ])
        .unwrap() else {
            panic!("expected Run");
        };
        assert_eq!(opts.autostart, Some(false));
        assert_eq!(opts.color, ColorMode::Never);
        assert_eq!(
            cmd,
            Command::Server(ServerCommand::Logs {
                lines: 25,
                follow: true
            })
        );
    }

    #[test]
    fn parses_scoped_attach_connect_and_help() {
        let ParseOutcome::Run(_, cmd) = parse_strs(&["attach", "alice@box/dev"]).unwrap() else {
            panic!("expected Run");
        };
        assert_eq!(
            cmd,
            Command::Attach(Some(SessionTarget::Scoped {
                server: "alice@box".into(),
                name: "dev".parse().unwrap(),
            }))
        );

        let ParseOutcome::Run(_, cmd) = parse_strs(&["connect", "alice@box"]).unwrap() else {
            panic!("expected Run");
        };
        assert_eq!(
            cmd,
            Command::Connect {
                server: "alice@box".into(),
                session: None,
            }
        );

        assert_eq!(
            parse_strs(&["server", "status", "--help"]).unwrap(),
            ParseOutcome::Help(SERVER_STATUS_USAGE)
        );
        assert_eq!(
            parse_strs(&["server"]).unwrap(),
            ParseOutcome::Run(
                GlobalOptions::default(),
                Command::Server(ServerCommand::Run {
                    scrollback: None,
                    grants: Default::default()
                })
            )
        );
        assert_eq!(
            parse_strs(&["server", "run", "--scrollback", "20000"]).unwrap(),
            ParseOutcome::Run(
                GlobalOptions::default(),
                Command::Server(ServerCommand::Run {
                    scrollback: Some(20_000),
                    grants: Default::default()
                })
            )
        );
        assert_eq!(
            parse_strs(&["history", "dev", "-n", "250", "--offset", "10", "--ansi"]).unwrap(),
            ParseOutcome::Run(
                GlobalOptions::default(),
                Command::History {
                    target: PaneTarget::Session("dev".parse().unwrap()),
                    offset: 10,
                    lines: 250,
                    ansi: true,
                }
            )
        );
        assert_eq!(
            parse_strs(&["search", "--pane", "3", "err.*", "-E", "-s", "-m", "50"]).unwrap(),
            ParseOutcome::Run(
                GlobalOptions::default(),
                Command::Search {
                    target: PaneTarget::Pane(3),
                    query: "err.*".into(),
                    case_sensitive: true,
                    regex: true,
                    max_matches: 50,
                }
            )
        );
    }

    #[test]
    fn rejects_conflicting_server_flags_and_invalid_durations() {
        assert!(parse_strs(&["--socket", "/tmp/a.sock", "-S", "prod", "list"]).is_err());
        assert!(parse_strs(&["--timeout", "0s", "list"]).is_err());
        assert!(parse_strs(&["--timeout", "999s", "list"]).is_err());
        assert!(parse_strs(&["--color", "purple", "list"]).is_err());
        assert!(parse_strs(&["server", "logs", "--lines", "0"]).is_err());
    }
}
