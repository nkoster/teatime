use std::{
    fs::{self, DirBuilder},
    os::unix::{fs::DirBuilderExt, process::ExitStatusExt},
    path::PathBuf,
    process::{Child, Command, Output, Stdio},
    sync::atomic::{AtomicU32, Ordering},
    time::Duration,
};

use teatime_protocol::{
    ANSI_DISPLAY, ATTACH_CAPABILITIES, FrameReader, Incoming, Message, SERVER_CONTROL, Size,
    VERSION, write_frame,
};
use tokio::{
    net::UnixStream,
    time::{sleep, timeout},
};

const WAIT: Duration = Duration::from_secs(8);
static SERIAL: AtomicU32 = AtomicU32::new(0);

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        loop {
            let path = std::env::temp_dir().join(format!(
                "tt-cmd-{}-{}",
                std::process::id(),
                SERIAL.fetch_add(1, Ordering::Relaxed)
            ));
            match DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => return Self(path),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => panic!("could not create fixture: {error}"),
            }
        }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_teatime"));
        command
            .args(args)
            .env("XDG_CONFIG_HOME", self.0.join("config"))
            .env("XDG_STATE_HOME", self.0.join("state"))
            .env("XDG_CACHE_HOME", self.0.join("cache"))
            .env("XDG_RUNTIME_DIR", &self.0)
            .env_remove("TEATIME_SOCKET")
            .env("SHELL", "/bin/sh")
            .env_remove("ENV")
            .env_remove("BASH_ENV")
            .current_dir(&self.0);
        command
    }

    fn call(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn json(&self, args: &[&str]) -> serde_json::Value {
        let output = self.command(&["--json"]).args(args).output().unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        serde_json::from_slice(&output.stdout).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Server(Child);

impl Server {
    fn signal_term(&self) {
        // SAFETY: This positive PID belongs to the foreground child started by the test.
        unsafe {
            libc::kill(self.0.id().try_into().unwrap(), libc::SIGTERM);
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_some() {
            return;
        }
        self.signal_term();
        for _ in 0..100 {
            if self.0.try_wait().ok().flatten().is_some() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[tokio::test]
async fn agent_socket_requires_a_safe_directory_and_never_admits_the_owner() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use tokio::io::AsyncReadExt;

    let fixture = Fixture::new();
    let dir = fixture.0.join("agents");
    fs::create_dir(&dir).unwrap();
    let path = dir.join("capture.sock");
    let uid = if teatime_unix::effective_uid() == 10002 {
        10003
    } else {
        10002
    };
    let spec = format!("{uid}:share:{}", path.display());
    let args = ["server", "run", "--agent-capture", &spec];
    for mode in [0o700, 0o770, 0o711] {
        fs::set_permissions(&dir, fs::Permissions::from_mode(mode)).unwrap();
        let mut server = Server(
            fixture
                .command(&args)
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        timeout(WAIT, async {
            while server.0.try_wait().unwrap().is_none() {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(!server.0.try_wait().unwrap().unwrap().success());
        assert!(!path.exists());
        assert!(!fixture.0.join("teatime/control.sock").exists());
    }
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o710)).unwrap();
    let mut server = Server(fixture.command(&args).spawn().unwrap());
    timeout(WAIT, async {
        while !path.exists() {
            assert!(server.0.try_wait().unwrap().is_none());
            sleep(Duration::from_millis(10)).await;
        }
        let mut stream = UnixStream::connect(&path).await.unwrap();
        assert_eq!(stream.read(&mut [0]).await.unwrap(), 0);
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o620);
        assert!(fixture.call(&["server", "stop"]).status.success());
        while server.0.try_wait().unwrap().is_none() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(!path.exists());
}

#[test]
fn cli_edits_and_validates_the_same_versioned_configuration() {
    let fixture = Fixture::new();
    assert!(fixture.call(&["--help"]).status.success());
    assert_eq!(
        fixture.json(&["config", "set", "appearance.toolbar", "\"right\""])["key"],
        "appearance.toolbar"
    );
    assert!(
        !fixture
            .call(&["config", "set", "appearance.toolbar", "\"other\""])
            .status
            .success()
    );
    assert!(fixture.call(&["config", "validate"]).status.success());
    let json: serde_json::Value =
        serde_json::from_slice(&fixture.call(&["config", "show"]).stdout).unwrap();
    assert_eq!(json["version"], 3);
    assert_eq!(json["appearance"]["toolbar"], "right");
    let file = fixture.0.join("juniper.json");
    assert_eq!(
        fixture.json(&["config", "export-theme", "Juniper", file.to_str().unwrap()])["theme"],
        "Juniper"
    );
    assert!(file.is_file());
    let imported = file.with_file_name("import.json");
    let mut theme: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    theme["theme"]["name"] = "Imported".into();
    fs::write(&imported, serde_json::to_vec(&theme).unwrap()).unwrap();
    assert_eq!(
        fixture.json(&["config", "import-theme", imported.to_str().unwrap()])["theme"],
        "Imported"
    );

    // `config bindings --json` lists built-in multiplexer actions and user overrides with line numbers.
    let bindings_out = fixture.call(&["config", "bindings", "--json"]);
    assert!(bindings_out.status.success(), "{bindings_out:?}");
    let bindings: serde_json::Value = serde_json::from_slice(&bindings_out.stdout).unwrap();
    let entries = bindings.as_array().unwrap();
    assert!(entries.iter().any(|b| b["action"] == "pane.split"));
    assert!(entries.iter().any(|b| b["action"] == "pane.send_key"));
    assert!(
        entries
            .iter()
            .any(|b| b["action"] == "client.sidebar.toggle")
    );

    assert!(
        fixture
            .call(&[
                "config",
                "set",
                "keybindings.bindings",
                "[{\"keys\":\"Alt+S\",\"action\":\"client.sidebar.toggle\"}]"
            ])
            .status
            .success()
    );
    let updated_out = fixture.call(&["config", "bindings", "--json"]);
    assert!(updated_out.status.success());
    let updated: serde_json::Value = serde_json::from_slice(&updated_out.stdout).unwrap();
    let custom = updated
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["keys"] == "Alt+S")
        .expect("custom binding present");
    assert_eq!(custom["action"], "client.sidebar.toggle");
    assert_eq!(custom["source"]["kind"], "file");
    assert!(custom["source"]["line"].as_u64().unwrap() > 1);
}

#[tokio::test]
async fn headless_entry_point_and_proxy_share_the_session_protocol() {
    let fixture = Fixture::new();
    let mut server = Server(
        fixture
            .command(&["server"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    timeout(WAIT, async {
        while !fixture.0.join("teatime/control.sock").exists() {
            assert!(server.0.try_wait().unwrap().is_none());
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let mut proxy = tokio::process::Command::from(fixture.command(&["proxy"]))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut send = proxy.stdin.take().unwrap();
    let mut receive = FrameReader::new(proxy.stdout.take().unwrap(), Incoming::Responses);
    timeout(WAIT, async {
        write_frame(&mut send, &Message::hello()).await.unwrap();
        assert!(matches!(
            receive.read().await.unwrap(),
            Some(Message::Welcome { .. })
        ));
        write_frame(&mut send, &Message::New("bridge".parse().unwrap()))
            .await
            .unwrap();
        assert_eq!(receive.read().await.unwrap(), Some(Message::Ok));
        assert!(proxy.wait().await.unwrap().success());
    })
    .await
    .unwrap();
    let sessions = fixture.call(&["list"]);
    assert!(sessions.status.success());
    assert!(sessions.stdout.starts_with(b"bridge\t"));
    assert_eq!(fixture.json(&["kill", "bridge"])["session"], "bridge");
    server.signal_term();
    let status = timeout(WAIT, async {
        loop {
            if let Some(status) = server.0.try_wait().unwrap() {
                break status;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(status.signal(), None);
    assert!(status.success());
}

struct StopOnDrop<'a>(&'a Fixture);

impl Drop for StopOnDrop<'_> {
    fn drop(&mut self) {
        if self.0.0.join("teatime/control.sock").exists() {
            let _ = self.0.call(&["server", "stop", "--timeout", "3s"]);
        }
    }
}

#[test]
fn server_lifecycle_autostart_logs_json_and_service_install() {
    let fixture = Fixture::new();
    let _guard = StopOnDrop(&fixture);

    // Per-subcommand help and invalid flag exit codes.
    assert!(
        fixture
            .call(&["server", "status", "--help"])
            .status
            .success()
    );
    assert_eq!(
        fixture.call(&["--timeout", "0s", "list"]).status.code(),
        Some(2)
    );

    // Status when stopped exits 3 with structured JSON and honors --color.
    let stopped_ansi = fixture.call(&["server", "status", "--color=always"]);
    assert_eq!(stopped_ansi.status.code(), Some(3));
    assert!(String::from_utf8_lossy(&stopped_ansi.stdout).contains("\x1b[33mstopped\x1b[0m"));
    let stopped_plain = fixture.call(&["server", "status", "--color=never"]);
    assert_eq!(stopped_plain.status.code(), Some(3));
    assert!(!String::from_utf8_lossy(&stopped_plain.stdout).contains('\x1b'));

    let stopped = fixture.call(&["server", "status", "--json"]);
    assert_eq!(stopped.status.code(), Some(3));
    let stopped_json: serde_json::Value = serde_json::from_slice(&stopped.stdout).unwrap();
    assert_eq!(stopped_json["running"], false);

    // --no-autostart fails without spawning a daemon.
    assert!(!fixture.call(&["--no-autostart", "list"]).status.success());
    assert!(!fixture.0.join("teatime/control.sock").exists());

    // `server start` starts detached daemon; second call reports already_running.
    let started = fixture.call(&["server", "start", "--json", "--timeout", "5s"]);
    assert!(started.status.success(), "{started:?}");
    let started_json: serde_json::Value = serde_json::from_slice(&started.stdout).unwrap();
    assert_eq!(started_json["status"], "started");

    let already = fixture.call(&["server", "start", "--json"]);
    assert!(already.status.success());
    let already_json: serde_json::Value = serde_json::from_slice(&already.stdout).unwrap();
    assert_eq!(already_json["status"], "already_running");

    // Create a session via unix:// URI with -S and inspect list + status as JSON.
    let uri = format!(
        "unix://{}",
        fixture.0.join("teatime/control.sock").display()
    );
    assert!(
        fixture
            .call(&["-S", &uri, "new", "work", "-v", "--color=never"])
            .status
            .success()
    );
    let listed = fixture.call(&["list", "--json"]);
    assert!(listed.status.success());
    let rows: serde_json::Value = serde_json::from_slice(&listed.stdout).unwrap();
    assert_eq!(rows.as_array().unwrap().len(), 1);
    assert_eq!(rows[0]["name"], "work");
    assert_eq!(rows[0]["windows"], 1);
    assert_eq!(rows[0]["panes"], 1);
    assert_eq!(rows[0]["attachments"], 0);
    assert!(rows[0]["age_secs"].is_u64());
    assert!(rows[0]["title"].is_string());
    assert!(rows[0]["cwd"].is_string());

    let status = fixture.call(&["server", "status", "--json"]);
    assert!(status.status.success());
    let status_json: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(status_json["running"], true);
    assert_eq!(status_json["protocol_version"], 1);
    assert_eq!(status_json["sessions"], 1);

    // Detached server logs are readable.
    let logs = fixture.call(&["server", "logs", "-n", "20"]);
    assert!(logs.status.success(), "{logs:?}");
    let log_text = String::from_utf8_lossy(&logs.stdout);
    assert!(log_text.contains("listening"), "{log_text}");

    // Stop the daemon gracefully and confirm status returns exit 3.
    let stop = fixture.call(&["server", "stop", "--json"]);
    assert!(stop.status.success(), "{stop:?}");
    let stop_json: serde_json::Value = serde_json::from_slice(&stop.stdout).unwrap();
    assert_eq!(stop_json["status"], "stopped");
    assert!(!fixture.0.join("teatime/control.sock").exists());
    assert_eq!(fixture.call(&["server", "status"]).status.code(), Some(3));

    // CLI session commands auto-start a missing local daemon when enabled.
    assert!(
        fixture
            .call(&["--autostart", "new", "auto"])
            .status
            .success()
    );
    let auto_list = fixture.call(&["list"]);
    assert!(auto_list.status.success());
    assert!(auto_list.stdout.starts_with(b"auto\t"));
    let alias = fixture.0.join("alias.sock");
    std::os::unix::fs::symlink("teatime/control.sock", &alias).unwrap();
    let stop = fixture.call(&["--socket", alias.to_str().unwrap(), "server", "stop"]);
    assert!(stop.status.success(), "{stop:?}");

    // User service install/uninstall works cleanly inside isolated XDG_CONFIG_HOME.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        let service = |sub, flag| {
            fixture
                .command(&["server", sub, flag, "--json"])
                .env("HOME", &fixture.0)
                .output()
                .unwrap()
        };
        let install = service("install", "--no-enable");
        assert!(install.status.success(), "{install:?}");
        let install_json: serde_json::Value = serde_json::from_slice(&install.stdout).unwrap();
        assert_eq!(install_json["state"], "installed");
        let unit_path = PathBuf::from(install_json["path"].as_str().unwrap());
        assert!(unit_path.is_file());

        let reinstall = service("install", "--no-enable");
        assert!(reinstall.status.success());
        let reinstall_json: serde_json::Value = serde_json::from_slice(&reinstall.stdout).unwrap();
        assert_eq!(reinstall_json["state"], "already_installed");

        let uninstall = service("uninstall", "--no-disable");
        assert!(uninstall.status.success());
        let uninstall_json: serde_json::Value = serde_json::from_slice(&uninstall.stdout).unwrap();
        assert_eq!(uninstall_json["state"], "removed");
        assert!(!unit_path.exists());
    }
}

#[tokio::test]
async fn local_server_stop_waits_for_socket_cleanup_without_reconnecting() {
    let fixture = Fixture::new();
    let socket = fixture.0.join("control.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let child = tokio::process::Command::from(fixture.command(&[
        "--socket",
        socket.to_str().unwrap(),
        "server",
        "stop",
        "--timeout",
        "1s",
    ]))
    .stderr(Stdio::piped())
    .kill_on_drop(true)
    .spawn()
    .unwrap();

    let output = timeout(WAIT, async {
        let (stream, _) = listener.accept().await.unwrap();
        let (reader, mut writer) = stream.into_split();
        let mut reader = FrameReader::new(reader, Incoming::Requests);
        let capabilities = ANSI_DISPLAY | SERVER_CONTROL;
        assert_eq!(
            reader.read().await.unwrap(),
            Some(Message::Hello {
                min: VERSION,
                max: VERSION,
                capabilities,
            })
        );
        write_frame(
            &mut writer,
            &Message::Welcome {
                version: VERSION,
                capabilities,
            },
        )
        .await
        .unwrap();
        assert_eq!(reader.read().await.unwrap(), Some(Message::Shutdown));
        write_frame(&mut writer, &Message::Ok).await.unwrap();
        drop((reader, writer));

        // A daemon can retain its socket while it stops accepting and reaps shells.
        tokio::select! {
            result = listener.accept() => panic!("unexpected shutdown probe: {result:?}"),
            result = child.wait_with_output() => result.unwrap(),
        }
    })
    .await
    .unwrap();
    assert!(!output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("server did not finish shutting down before timeout"),
        "{output:?}"
    );
}

#[test]
fn cli_remote_ssh_transport_relays_commands_and_surfaces_stderr() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = Fixture::new();
    let _guard = StopOnDrop(&fixture);
    assert!(fixture.call(&["server", "start"]).status.success());

    // Register a remote host label in config.json.
    assert!(
        fixture
            .call(&[
                "config",
                "set",
                "remote_hosts",
                "[{\"label\":\"lab\",\"host\":\"tester@lab.local\"}]"
            ])
            .status
            .success()
    );

    // Create a mock `ssh` binary in a private bin dir prepended to PATH that verifies
    // the expected OpenSSH flags and bridges to the fixture's local `teatime proxy`.
    let bin_dir = fixture.0.join("bin");
    fs::create_dir(&bin_dir).unwrap();
    let ssh_script = bin_dir.join("ssh");
    let exe = env!("CARGO_BIN_EXE_teatime");
    fs::write(
        &ssh_script,
        format!(
            "#!/bin/sh\n\
             set -eu\n\
             host=''\n\
             no_forward=0\n\
             while [ \"$#\" -gt 0 ]; do\n\
               case \"$1\" in\n\
                 -a) no_forward=1; shift ;;\n\
                 -T) shift ;;\n\
                 -o) shift 2 ;;\n\
                 --) shift; host=\"$1\"; shift; break ;;\n\
                 *) exit 2 ;;\n\
               esac\n\
             done\n\
             [ \"$no_forward\" = 1 ]\n\
             if [ \"$host\" = 'broken@host' ]; then\n\
               echo 'Permission denied (publickey).' >&2\n\
               exit 255\n\
             fi\n\
             exec '{exe}' proxy\n"
        ),
    )
    .unwrap();
    fs::set_permissions(&ssh_script, fs::Permissions::from_mode(0o700)).unwrap();

    let path_env = format!(
        "{}:{}",
        bin_dir.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let call_with_ssh = |args: &[&str]| {
        fixture
            .command(args)
            .env("PATH", &path_env)
            .output()
            .unwrap()
    };

    // Create, list, query status, and kill a session via the configured `lab` label.
    let create = call_with_ssh(&["-S", "lab", "new", "remote-one"]);
    assert!(create.status.success(), "{create:?}");

    let list = call_with_ssh(&["-S", "ssh://tester@lab.local", "list", "--json"]);
    assert!(list.status.success(), "{list:?}");
    let rows: serde_json::Value = serde_json::from_slice(&list.stdout).unwrap();
    assert_eq!(rows[0]["name"], "remote-one");

    let renamed = call_with_ssh(&["rename", "lab/remote-one", "remote-two", "--json"]);
    assert!(renamed.status.success(), "{renamed:?}");
    let rename_json: serde_json::Value = serde_json::from_slice(&renamed.stdout).unwrap();
    assert_eq!(rename_json["ok"], true);
    assert_eq!(rename_json["old"], "remote-one");
    assert_eq!(rename_json["session"], "remote-two");

    let captured = call_with_ssh(&["-S", "lab", "capture", "remote-two", "-n", "4", "--json"]);
    assert!(captured.status.success(), "{captured:?}");
    let rows: serde_json::Value = serde_json::from_slice(&captured.stdout).unwrap();
    assert_eq!(rows["rows"].as_array().unwrap().len(), 4);

    let status = call_with_ssh(&["-S", "lab", "server", "status", "--json"]);
    assert!(status.status.success(), "{status:?}");
    let status_json: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(status_json["running"], true);
    assert_eq!(status_json["server"], "ssh://tester@lab.local");

    // Scoped `HOST/NAME` kill works cleanly over SSH.
    let kill = call_with_ssh(&["kill", "lab/remote-two"]);
    assert!(kill.status.success(), "{kill:?}");

    // Failed SSH handshake surfaces bounded stderr diagnostics.
    let failed = call_with_ssh(&["-S", "broken@host", "list"]);
    assert!(!failed.status.success());
    let stderr = String::from_utf8_lossy(&failed.stderr);
    assert!(
        stderr.contains("Permission denied (publickey)."),
        "expected SSH diagnostic in stderr, got: {stderr}"
    );

    assert!(fixture.call(&["server", "stop"]).status.success());
}

#[tokio::test]
async fn cli_server_multiplexing_and_client_control_ipc() {
    use std::os::unix::fs::PermissionsExt;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::UnixListener;

    let fixture = Fixture::new();
    let _guard = StopOnDrop(&fixture);
    assert!(fixture.call(&["server", "start"]).status.success());
    assert_eq!(fixture.json(&["new", "dev"])["session"], "dev");

    // Inspect initial server layout via CLI.
    let layout_out = fixture.call(&["session", "layout", "dev", "--json"]);
    assert!(layout_out.status.success(), "{layout_out:?}");
    let layout: serde_json::Value = serde_json::from_slice(&layout_out.stdout).unwrap();
    let win1 = layout["windows"][0]["id"].as_u64().unwrap();
    let pane1 = layout["windows"][0]["active_pane"].as_u64().unwrap();

    // Split pane 1, create window 2, rename window 1, resize split, and close pane 2.
    let split_out = fixture.call(&[
        "pane",
        "split",
        "dev",
        &pane1.to_string(),
        "right",
        "--json",
    ]);
    assert!(split_out.status.success(), "{split_out:?}");
    let split: serde_json::Value = serde_json::from_slice(&split_out.stdout).unwrap();
    let pane2 = split["pane_id"].as_u64().unwrap();

    let win_out = fixture.call(&["window", "new", "dev", "logs", "--json"]);
    assert!(win_out.status.success(), "{win_out:?}");
    let new_win: serde_json::Value = serde_json::from_slice(&win_out.stdout).unwrap();
    assert!(new_win["window_id"].as_u64().unwrap() > win1);

    assert_eq!(
        fixture.json(&["window", "rename", "dev", &win1.to_string(), "main"])["window_id"],
        win1
    );
    assert_eq!(
        fixture.json(&["pane", "resize", "dev", &pane2.to_string(), "600"])["share_milli"],
        600
    );
    assert_eq!(
        fixture.json(&[
            "pane",
            "select",
            "dev",
            &win1.to_string(),
            &pane1.to_string()
        ])["pane_id"],
        pane1
    );
    assert_eq!(
        fixture.json(&["pane", "close", "dev", &pane2.to_string()])["pane_id"],
        pane2
    );

    // Verify client-control IPC discovery (`teatime clients`) and `-C` action dispatch.
    let clients_dir = fixture.0.join("teatime/clients");
    fs::create_dir_all(&clients_dir).unwrap();
    fs::set_permissions(&clients_dir, fs::Permissions::from_mode(0o700)).unwrap();
    let sock_path = clients_dir.join("gui-test.sock");
    let listener = UnixListener::bind(&sock_path).unwrap();
    fs::set_permissions(&sock_path, fs::Permissions::from_mode(0o600)).unwrap();

    let sock_for_server = sock_path.clone();
    let mock_client = tokio::spawn(async move {
        let mut received_actions = Vec::new();
        for _ in 0..3 {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut hdr = [0u8; 4];
            stream.read_exact(&mut hdr).await.unwrap();
            let len = u32::from_be_bytes(hdr) as usize;
            let mut body = vec![0u8; len];
            stream.read_exact(&mut body).await.unwrap();
            let req: serde_json::Value = serde_json::from_slice(&body).unwrap();
            let reply = if req["type"] == "info" {
                serde_json::json!({
                    "type": "info",
                    "id": "gui-test",
                    "label": "desk",
                    "pid": std::process::id(),
                    "windows": 1,
                    "socket": sock_for_server,
                })
            } else {
                received_actions.push(req["action"].clone());
                serde_json::json!({ "type": "ok" })
            };
            let out = serde_json::to_vec(&reply).unwrap();
            stream
                .write_all(&(out.len() as u32).to_be_bytes())
                .await
                .unwrap();
            stream.write_all(&out).await.unwrap();
        }
        received_actions
    });

    // Spawn CLI invocations on blocking threads so the local mock_client task stays responsive.
    let clients_out = tokio::task::spawn_blocking({
        let mut cmd = fixture.command(&["clients", "--json"]);
        move || cmd.output().unwrap()
    })
    .await
    .unwrap();
    assert!(clients_out.status.success(), "{clients_out:?}");
    let clients_json: serde_json::Value = serde_json::from_slice(&clients_out.stdout).unwrap();
    assert_eq!(clients_json[0]["id"], "gui-test");
    assert_eq!(clients_json[0]["label"], "desk");

    let action_out = tokio::task::spawn_blocking({
        let mut cmd = fixture.command(&[
            "-C",
            "desk",
            "action",
            "client.tab.rename",
            "{\"title\":\"working\"}",
            "--json",
        ]);
        move || cmd.output().unwrap()
    })
    .await
    .unwrap();
    assert!(action_out.status.success(), "{action_out:?}");
    let result: serde_json::Value = serde_json::from_slice(&action_out.stdout).unwrap();
    assert_eq!(result["action"], "client.tab.rename");
    assert_eq!(result["client"], "gui-test");
    let actions = timeout(WAIT, mock_client).await.unwrap().unwrap();
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0]["action"], "client.tab.rename");
    assert_eq!(actions[0]["args"]["title"], "working");

    assert!(fixture.call(&["server", "stop"]).status.success());
}

fn history_slice(offset: u32, total_lines: u32, rows: &[&str]) -> Message {
    Message::ScrollbackSlice {
        total_lines,
        offset,
        rows: rows.iter().map(|row| row.to_string()).collect(),
    }
}

async fn history_with_replies(streaming: bool, replies: &[Message]) -> Output {
    use teatime_protocol::{HISTORY_STREAM, PaneTarget, SCROLLBACK};

    let fixture = Fixture::new();
    let socket = fixture.0.join("history.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let server = async {
        let mut received = 0u16;
        let mut replies = replies.iter().peekable();
        while replies.peek().is_some() {
            let (stream, _) = listener.accept().await.unwrap();
            let (read, mut write) = stream.into_split();
            let mut reader = FrameReader::new(read, Incoming::Requests);
            let Some(Message::Hello { capabilities, .. }) = reader.read().await.unwrap() else {
                panic!("expected handshake");
            };
            assert_ne!(capabilities & SCROLLBACK, 0);
            if streaming {
                assert_ne!(capabilities & HISTORY_STREAM, 0);
            }
            write_frame(
                &mut write,
                &Message::Welcome {
                    version: VERSION,
                    capabilities: ANSI_DISPLAY
                        | SCROLLBACK
                        | if streaming { HISTORY_STREAM } else { 0 },
                },
            )
            .await
            .unwrap();
            assert_eq!(
                reader.read().await.unwrap(),
                Some(Message::ScrollbackQuery {
                    target: PaneTarget::Pane(42),
                    offset: 7 + u32::from(received),
                    limit: 512 - received,
                })
            );
            for reply in replies.by_ref() {
                write_frame(&mut write, reply).await.unwrap();
                if let Message::ScrollbackSlice { rows, .. } = reply {
                    received += rows.len() as u16;
                }
                if !streaming {
                    break;
                }
            }
        }
    };
    let mut command = tokio::process::Command::from(fixture.command(&[
        "--socket",
        socket.to_str().unwrap(),
        "history",
        "--pane",
        "42",
        "--offset",
        "7",
        "-n",
        "512",
        "--ansi",
        "--json",
    ]));
    timeout(WAIT, async {
        let ((), output) = tokio::join!(server, command.kill_on_drop(true).output());
        output.unwrap()
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn cli_history_joins_short_slices_from_newest_to_oldest() {
    let styled = "\x1b[32m界e\u{301}\x1b[0m";
    for streaming in [false, true] {
        let output = history_with_replies(
            streaming,
            &[
                history_slice(7, 11, &["", "last"]),
                history_slice(9, 11, &[styled]),
                history_slice(10, 11, &["first"]),
            ],
        )
        .await;
        assert!(output.status.success(), "{output:?}");
        let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(result["offset"], 7);
        assert_eq!(result["total_lines"], 11);
        assert_eq!(
            result["rows"],
            serde_json::json!(["first", styled, "", "last"])
        );
    }
}

#[tokio::test]
async fn cli_history_rejects_stalled_or_changed_ranges_without_partial_output() {
    for streaming in [false, true] {
        for reply in [
            history_slice(8, 11, &[]),
            history_slice(8, 12, &["older"]),
            history_slice(7, 11, &["duplicate"]),
            history_slice(8, 11, &["1", "2", "3", "4"]),
        ] {
            let output =
                history_with_replies(streaming, &[history_slice(7, 11, &["last"]), reply]).await;
            assert!(!output.status.success());
            assert!(output.stdout.is_empty());
            assert!(String::from_utf8_lossy(&output.stderr).contains("scrollback"));
        }
    }
}

#[tokio::test]
async fn interrupted_history_stream_discards_rows_on_disconnect_or_missing_range() {
    for missing in [false, true] {
        let mut replies = vec![history_slice(7, 11, &["last"])];
        if missing {
            replies.push(Message::Error {
                code: teatime_protocol::ErrorCode::Missing,
                detail: "scrollback range unavailable".into(),
            });
        }
        let output = history_with_replies(true, &replies).await;
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        if missing {
            assert!(
                String::from_utf8_lossy(&output.stderr).contains("scrollback range unavailable")
            );
        }
    }
}

#[tokio::test]
async fn cli_history_and_search_query_deep_scrollback_and_json() {
    let fixture = Fixture::new();
    let _guard = StopOnDrop(&fixture);
    let started = fixture.call(&["server", "start", "--scrollback", "1500", "--json"]);
    assert!(started.status.success(), "{started:?}");
    assert!(fixture.call(&["new", "hist"]).status.success());

    // Populate >200 lines of output via protocol Attach so deep scrollback is exercised.
    let socket = fixture.0.join("teatime/control.sock");
    let stream = UnixStream::connect(&socket).await.unwrap();
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = FrameReader::new(read_half, Incoming::Responses);
    write_frame(
        &mut write_half,
        &Message::Hello {
            min: VERSION,
            max: VERSION,
            capabilities: ATTACH_CAPABILITIES,
        },
    )
    .await
    .unwrap();
    assert!(matches!(
        reader.read().await.unwrap(),
        Some(Message::Welcome { .. })
    ));
    write_frame(
        &mut write_half,
        &Message::Attach {
            name: "hist".parse().unwrap(),
            size: Size::new(8, 80).unwrap(),
        },
    )
    .await
    .unwrap();
    assert!(matches!(
        reader.read().await.unwrap(),
        Some(Message::AttachedIdentity(_))
    ));
    assert!(matches!(
        reader.read().await.unwrap(),
        Some(Message::Snapshot { seq: 0, .. })
    ));
    let script_path = fixture.0.join("gen_hist.sh");
    fs::write(
        &script_path,
        "i=0\nwhile [ $i -lt 250 ]; do\n  printf '\\033[32mline-%03d\\033[0m\\n' $i\n  i=$((i+1))\ndone\necho HIST_CLI_READY\n",
    )
    .unwrap();
    let run_cmd = format!("sh {}\n", script_path.display());
    write_frame(&mut write_half, &Message::Input(run_cmd.into_bytes()))
        .await
        .unwrap();

    let mut seen = String::new();
    timeout(WAIT, async {
        while !seen.contains("HIST_CLI_READY") {
            if let Ok(Some(Message::Snapshot { ansi, .. } | Message::Update { ansi, .. })) =
                reader.read().await
            {
                seen.push_str(&ansi);
            }
        }
    })
    .await
    .unwrap();
    write_frame(&mut write_half, &Message::Detach)
        .await
        .unwrap();
    let _ = reader.read().await.unwrap();

    // `teatime history` retrieves paginated rows with JSON and ANSI modes.
    let hist_json = fixture.call(&["history", "hist", "-n", "40", "--offset", "20", "--json"]);
    assert!(hist_json.status.success(), "{hist_json:?}");
    let parsed: serde_json::Value = serde_json::from_slice(&hist_json.stdout).unwrap();
    assert!(parsed["total_lines"].as_u64().unwrap() >= 200);
    assert_eq!(parsed["offset"], 20);
    assert_eq!(parsed["rows"].as_array().unwrap().len(), 40);

    let hist_ansi = fixture.call(&["history", "hist", "-n", "10", "--ansi"]);
    assert!(hist_ansi.status.success(), "{hist_ansi:?}");
    let ansi_text = String::from_utf8(hist_ansi.stdout).unwrap();
    assert!(
        ansi_text.contains("\x1b["),
        "expected ANSI codes in --ansi output"
    );

    // `teatime search` supports regex + JSON and fails cleanly on invalid regex.
    let search_json = fixture.call(&["search", "hist", "line-0[12]0", "-E", "--json"]);
    assert!(search_json.status.success(), "{search_json:?}");
    let search_val: serde_json::Value = serde_json::from_slice(&search_json.stdout).unwrap();
    assert_eq!(search_val["hits"].as_array().unwrap().len(), 2);

    let bad_regex = fixture.call(&["search", "hist", "[bad", "-E"]);
    assert!(!bad_regex.status.success());

    assert!(fixture.call(&["server", "stop"]).status.success());
}

#[tokio::test]
async fn agent_capture_and_input_keep_the_pane_running_without_an_attachment() {
    let fixture = Fixture::new();
    let _server = Server(
        fixture
            .command(&["server", "run", "--scrollback", "256"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let socket = fixture.0.join("teatime/control.sock");
    timeout(WAIT, async {
        while !socket.exists() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    fixture.json(&["new", "agent"]);
    let layout = fixture.json(&["session", "layout", "agent"]);
    let pane = layout["windows"][0]["active_pane"].to_string();

    let (read, mut write) = UnixStream::connect(&socket).await.unwrap().into_split();
    let mut reader = FrameReader::new(read, Incoming::Responses);
    write_frame(
        &mut write,
        &Message::Hello {
            min: VERSION,
            max: VERSION,
            capabilities: ATTACH_CAPABILITIES,
        },
    )
    .await
    .unwrap();
    assert!(matches!(
        reader.read().await.unwrap(),
        Some(Message::Welcome { .. })
    ));
    let size = Size::new(8, 72).unwrap();
    write_frame(
        &mut write,
        &Message::Attach {
            name: "agent".parse().unwrap(),
            size,
        },
    )
    .await
    .unwrap();
    assert!(matches!(
        reader.read().await.unwrap(),
        Some(Message::AttachedIdentity(_))
    ));
    assert!(
        matches!(reader.read().await.unwrap(), Some(Message::Snapshot { size: actual, .. }) if size == actual)
    );
    let live = fixture.json(&["capture", "--pane", &pane]);
    assert_eq!(live["total_lines"], 8);
    let exclusive = fixture.call(&["pane", "send-key", &pane, "Enter", "--json"]);
    assert!(!exclusive.status.success());
    assert!(String::from_utf8_lossy(&exclusive.stderr).contains("exclusive"));
    // Disconnect without detaching. The next request waits for the daemon to release it.
    drop((reader, write));

    for rejected in ["echo bad\n", "\x1b[201~", "", "\u{0085}"] {
        let output = fixture.call(&["--json", "pane", "send-text", &pane, "--", rejected]);
        assert_eq!(output.status.code(), Some(2), "{output:?}");
    }

    let source = fixture.0.join("generate.sh");
    fs::write(
        &source,
        r#"
i=0
while [ "$i" -lt 40 ]; do
    printf '\033[32mold-%02d\033[0m\n' "$i"
    i=$((i + 1))
done
printf 'capture-ready-%s\n' "$(stty size)"
"#,
    )
    .unwrap();
    let script = "sh ./generate.sh";
    let sent = timeout(WAIT, async {
        loop {
            let result = fixture.call(&["--json", "pane", "send-text", &pane, "--", script]);
            if result.status.success() {
                break serde_json::from_slice::<serde_json::Value>(&result.stdout).unwrap();
            }
            assert!(
                String::from_utf8_lossy(&result.stderr).contains("exclusive"),
                "{result:?}"
            );
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(sent["ok"], true);
    let read = || fixture.json(&["capture", "agent", "--history", "-n", "80"]);
    assert!(
        !read()["rows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row.as_str().unwrap().contains("capture-ready"))
    );
    assert_eq!(
        fixture.json(&["pane", "send-key", &pane, "Enter"])["pane_id"].to_string(),
        pane
    );
    let capture = timeout(WAIT, async {
        loop {
            let captured = read();
            if captured["rows"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row == "capture-ready-8 72")
            {
                break captured;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(
        capture["rows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row == "old-00")
    );
    assert_eq!(capture["truncated"], false);
    let page = fixture.json(&[
        "capture",
        "--pane",
        &pane,
        "--history",
        "--offset",
        "8",
        "-n",
        "4",
    ]);
    assert_eq!(page["offset"], 8);
    assert_eq!(page["rows"].as_array().unwrap().len(), 4);
    let clamped = fixture.json(&["capture", "agent", "--offset", "1000"]);
    assert_eq!(clamped["offset"], 8);
    assert!(clamped["rows"].as_array().unwrap().is_empty());

    fs::write(
        &source,
        r#"
stty -icanon -echo min 1 time 0
printf '\033[?2004h\033[?1h\r\nraw-input-%s\r\n' ready
dd bs=1 count=16 2>/dev/null | od -A n -t x1
stty sane
printf '\033[?2004l\033[?1l\n'
"#,
    )
    .unwrap();
    fixture.json(&["pane", "send-text", &pane, "--", script]);
    fixture.json(&["pane", "send-key", &pane, "Enter"]);
    timeout(WAIT, async {
        while !read()["rows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row == "raw-input-ready")
        {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    fixture.json(&["pane", "send-text", &pane, "--", "x"]);
    fixture.json(&["pane", "send-key", &pane, "Up"]);
    timeout(WAIT, async {
        while !read()["rows"].as_array().unwrap().iter().any(|row| {
            row.as_str().unwrap().trim() == "1b 5b 32 30 30 7e 78 1b 5b 32 30 31 7e 1b 4f 41"
        }) {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    fixture.json(&["kill", "agent"]);
    assert!(
        !fixture
            .call(&["pane", "send-key", &pane, "Enter"])
            .status
            .success()
    );
    assert_eq!(fixture.json(&["server", "stop"])["status"], "stopped");
}

#[test]
fn skill_setup_checks_installs_and_merges_provider_files() {
    use serde_json::{Value, json};

    let fixture = Fixture::new();
    let codex = fixture.0.join("codex-custom");
    let call = |args: &[&str], code| {
        let output = fixture
            .command(&["--json", "skill", "setup"])
            .args(args)
            .env("HOME", &fixture.0)
            .env("CODEX_HOME", &codex)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(code), "{output:?}");
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };
    let skill = fixture.0.join(".agents/skills/teatime/SKILL.md");
    assert_eq!(call(&["--check"], 3)["status"], "missing");
    assert!(!fixture.0.join(".agents").exists());
    assert!(!codex.exists());
    let path = codex.join("hooks.json");
    fs::create_dir(&codex).unwrap();
    let unrelated =
        json!({"matcher":"startup", "hooks":[{"type":"command","command":"echo custom"}]});
    fs::write(
        &path,
        serde_json::to_vec(&json!({
            "description":"user hooks", "hooks":{"SessionStart":[unrelated], "Stop":[]}
        }))
        .unwrap(),
    )
    .unwrap();

    let installed = call(&[], 0);
    assert_eq!(installed["status"], "installed");
    assert_eq!(installed["skills"][0]["path"], skill.to_str().unwrap());
    assert!(
        fixture
            .0
            .join(".agents/skills/teatime-migrate/SKILL.md")
            .is_file()
    );
    assert!(
        fixture
            .0
            .join(".agents/skills/teatime-remote/SKILL.md")
            .is_file()
    );
    let bytes = fs::read(&path).unwrap();
    let hooks: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(hooks["description"], "user hooks");
    assert_eq!(hooks["hooks"]["SessionStart"][0], unrelated);
    assert_eq!(hooks["hooks"]["SessionStart"].as_array().unwrap().len(), 2);
    assert_eq!(hooks["hooks"]["Stop"], json!([]));
    let command = hooks["hooks"]["SessionStart"][1]["hooks"][0]["command"]
        .as_str()
        .unwrap();
    let cli = fixture.0.join("teatime");
    // The availability hook inspects PATH and emits context without executing the CLI.
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_teatime"), cli).unwrap();
    let ran = Command::new("/bin/sh")
        .args(["-c", command])
        .env("PATH", &fixture.0)
        .current_dir(&fixture.0)
        .output()
        .unwrap();
    assert!(ran.status.success(), "{ran:?}");
    assert!(String::from_utf8_lossy(&ran.stdout).starts_with("Teatime CLI is available."));
    let before = fs::metadata(&path).unwrap().modified().unwrap();
    let rerun = call(&["--agent", "codex"], 0);
    assert_eq!(rerun["status"], "unchanged");
    assert_eq!(rerun["hooks"]["sha256"], installed["hooks"]["sha256"]);
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), before);
    assert_eq!(call(&["--check"], 0)["status"], "unchanged");
    fs::write(&skill, "old skill").unwrap();
    assert_eq!(call(&["--check"], 3)["status"], "outdated");
    assert_eq!(fs::read_to_string(&skill).unwrap(), "old skill");
    assert_eq!(call(&[], 0)["status"], "updated");
    assert_eq!(call(&["--check"], 0)["status"], "unchanged");

    let opencode = call(&["--agent=opencode"], 0);
    assert_eq!(opencode["hooks"]["status"], "skipped");
    assert!(opencode["hooks"]["path"].is_null());
    assert!(
        fixture
            .0
            .join("config/opencode/skills/teatime/SKILL.md")
            .is_file()
    );
    assert!(!fixture.0.join("config/opencode/hooks.json").exists());
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert_eq!(
        call(&["--agent=opencode", "--check"], 0)["status"],
        "unchanged"
    );
}

#[test]
fn skill_setup_installs_and_merges_antigravity_skills_and_hooks() {
    use serde_json::{Value, json};

    let fixture = Fixture::new();
    let call = |args: &[&str], code| {
        let output = fixture
            .command(&["--json", "skill", "setup"])
            .args(args)
            .env("HOME", &fixture.0)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(code), "{output:?}");
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };

    let gemini_config = fixture.0.join(".gemini/config");
    let skill = gemini_config.join("skills/teatime/SKILL.md");
    let hooks_path = gemini_config.join("hooks.json");

    assert_eq!(
        call(&["--agent", "antigravity", "--check"], 3)["status"],
        "missing"
    );
    assert!(!fixture.0.join(".gemini").exists());

    fs::create_dir_all(&gemini_config).unwrap();
    let unrelated = json!({
        "PostToolUse": [
            {
                "matcher": "run_command",
                "hooks": [{"type": "command", "command": "./scripts/lint.sh", "timeout": 10}]
            }
        ]
    });
    fs::write(
        &hooks_path,
        serde_json::to_vec(&json!({ "lint-checker": unrelated })).unwrap(),
    )
    .unwrap();

    let installed = call(&["--agent", "antigravity"], 0);
    assert_eq!(installed["agent"], "antigravity");
    assert_eq!(installed["status"], "installed");
    assert_eq!(installed["skills"][0]["path"], skill.to_str().unwrap());
    assert_eq!(installed["hooks"]["status"], "installed");
    assert_eq!(installed["hooks"]["path"], hooks_path.to_str().unwrap());
    assert!(
        gemini_config
            .join("skills/teatime-migrate/SKILL.md")
            .is_file()
    );
    assert!(
        gemini_config
            .join("skills/teatime-remote/SKILL.md")
            .is_file()
    );

    let bytes = fs::read(&hooks_path).unwrap();
    let hooks: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(hooks["lint-checker"], unrelated);
    let session_start = hooks["teatime"]["SessionStart"].as_array().unwrap();
    assert_eq!(session_start.len(), 1);
    assert_eq!(session_start[0]["type"], "command");
    assert_eq!(session_start[0]["timeout"], 3);
    let command = session_start[0]["command"].as_str().unwrap();

    let bin_dir = fixture.0.join("bin");
    fs::create_dir(&bin_dir).unwrap();
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_teatime"), bin_dir.join("teatime")).unwrap();
    let ran_with_cli = Command::new("/bin/sh")
        .args(["-c", command])
        .env("PATH", &bin_dir)
        .current_dir(&fixture.0)
        .output()
        .unwrap();
    assert!(ran_with_cli.status.success(), "{ran_with_cli:?}");
    let payload: Value = serde_json::from_slice(&ran_with_cli.stdout).unwrap();
    assert!(
        payload["injectSteps"][0]["systemMessage"]["systemMessage"]
            .as_str()
            .unwrap()
            .starts_with("Teatime CLI is available.")
    );

    let empty_bin = fixture.0.join("empty-bin");
    fs::create_dir(&empty_bin).unwrap();
    let ran_without_cli = Command::new("/bin/sh")
        .args(["-c", command])
        .env("PATH", &empty_bin)
        .current_dir(&fixture.0)
        .output()
        .unwrap();
    assert!(ran_without_cli.status.success(), "{ran_without_cli:?}");
    assert_eq!(
        serde_json::from_slice::<Value>(&ran_without_cli.stdout).unwrap(),
        json!({})
    );

    let before = fs::metadata(&hooks_path).unwrap().modified().unwrap();
    let rerun = call(&["--agent=antigravity"], 0);
    assert_eq!(rerun["status"], "unchanged");
    assert_eq!(rerun["hooks"]["sha256"], installed["hooks"]["sha256"]);
    assert_eq!(fs::read(&hooks_path).unwrap(), bytes);
    assert_eq!(
        fs::metadata(&hooks_path).unwrap().modified().unwrap(),
        before
    );
    assert_eq!(
        call(&["--agent=antigravity", "--check"], 0)["status"],
        "unchanged"
    );

    fs::write(
        &hooks_path,
        serde_json::to_vec(&json!({
            "lint-checker": unrelated,
            "teatime": { "SessionStart": [{"type": "command", "command": "echo stale"}] }
        }))
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        call(&["--agent", "antigravity", "--check"], 3)["status"],
        "outdated"
    );
    let updated = call(&["--agent", "antigravity"], 0);
    assert_eq!(updated["status"], "updated");
    assert_eq!(updated["hooks"]["status"], "updated");
    let after_update: Value = serde_json::from_slice(&fs::read(&hooks_path).unwrap()).unwrap();
    assert_eq!(after_update["lint-checker"], unrelated);
    assert_eq!(
        after_update["teatime"]["SessionStart"][0]["command"],
        command
    );

    // Reject malformed hooks.json and non-object managed entries without overwriting.
    for malformed in [
        b"[]".as_slice(),
        b"{not json".as_slice(),
        b"{\"teatime\":[]}".as_slice(),
    ] {
        fs::write(&hooks_path, malformed).unwrap();
        let failed = fixture
            .command(&["--json", "skill", "setup", "--agent", "antigravity"])
            .env("HOME", &fixture.0)
            .output()
            .unwrap();
        assert!(!failed.status.success(), "{failed:?}");
        assert_eq!(fs::read(&hooks_path).unwrap(), malformed);
    }

    let unknown = fixture
        .command(&["skill", "setup", "--agent", "unknown"])
        .env("HOME", &fixture.0)
        .output()
        .unwrap();
    assert!(!unknown.status.success());
    let stderr = String::from_utf8_lossy(&unknown.stderr);
    for name in [
        "codex",
        "claude",
        "copilot",
        "gemini",
        "antigravity",
        "cursor",
        "opencode",
        "agents",
    ] {
        assert!(stderr.contains(name), "missing {name} in {stderr}");
    }
}

#[test]
fn skill_setup_supports_claude_copilot_gemini_cursor_and_agents() {
    use serde_json::{Value, json};

    let fixture = Fixture::new();
    let claude_dir = fixture.0.join("claude-custom");
    let copilot_dir = fixture.0.join("copilot-custom");
    let bin_dir = fixture.0.join("bin");
    let empty_bin = fixture.0.join("empty-bin");
    fs::create_dir(&bin_dir).unwrap();
    fs::create_dir(&empty_bin).unwrap();
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_teatime"), bin_dir.join("teatime")).unwrap();

    let call = |args: &[&str], code| {
        let output = fixture
            .command(&["--json", "skill", "setup"])
            .args(args)
            .env("HOME", &fixture.0)
            .env("CLAUDE_CONFIG_DIR", &claude_dir)
            .env("COPILOT_HOME", &copilot_dir)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(code), "{output:?}");
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };
    let run_hook = |cmd: &str, path_dir: &std::path::Path| {
        let out = Command::new("/bin/sh")
            .args(["-c", cmd])
            .env("PATH", path_dir)
            .current_dir(&fixture.0)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        out.stdout
    };

    // 1. Claude Code (`CLAUDE_CONFIG_DIR/skills` + `CLAUDE_CONFIG_DIR/settings.json`)
    assert_eq!(
        call(&["--agent", "claude", "--check"], 3)["status"],
        "missing"
    );
    assert!(!claude_dir.exists());
    fs::create_dir_all(&claude_dir).unwrap();
    let claude_settings = claude_dir.join("settings.json");
    let claude_unrelated =
        json!({"matcher": "resume", "hooks": [{"type": "command", "command": "echo hi"}]});
    fs::write(
        &claude_settings,
        serde_json::to_vec(&json!({
            "model": "sonnet",
            "hooks": {"SessionStart": [claude_unrelated], "Stop": []}
        }))
        .unwrap(),
    )
    .unwrap();
    let claude = call(&["--agent", "claude"], 0);
    assert_eq!(claude["status"], "installed");
    assert!(claude_dir.join("skills/teatime/SKILL.md").is_file());
    let claude_doc: Value = serde_json::from_slice(&fs::read(&claude_settings).unwrap()).unwrap();
    assert_eq!(claude_doc["model"], "sonnet");
    assert_eq!(claude_doc["hooks"]["SessionStart"][0], claude_unrelated);
    assert_eq!(claude_doc["hooks"]["Stop"], json!([]));
    let claude_cmd = claude_doc["hooks"]["SessionStart"][1]["hooks"][0]["command"]
        .as_str()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&run_hook(claude_cmd, &bin_dir))
            .starts_with("Teatime CLI is available.")
    );
    assert!(run_hook(claude_cmd, &empty_bin).is_empty());
    assert_eq!(call(&["--agent", "claude"], 0)["status"], "unchanged");
    assert_eq!(
        call(&["--agent", "claude", "--check"], 0)["status"],
        "unchanged"
    );

    // 2. GitHub Copilot CLI (`COPILOT_HOME/skills` + `COPILOT_HOME/hooks/teatime.json`)
    assert_eq!(
        call(&["--agent", "copilot", "--check"], 3)["status"],
        "missing"
    );
    assert!(!copilot_dir.exists());
    let copilot_hooks_dir = copilot_dir.join("hooks");
    fs::create_dir_all(&copilot_hooks_dir).unwrap();
    let user_copilot_hook = copilot_hooks_dir.join("user.json");
    fs::write(&user_copilot_hook, b"{\"version\":1,\"hooks\":{}}\n").unwrap();
    let copilot = call(&["--agent", "copilot"], 0);
    assert_eq!(copilot["status"], "installed");
    assert!(copilot_dir.join("skills/teatime/SKILL.md").is_file());
    let copilot_hook_path = copilot_hooks_dir.join("teatime.json");
    let copilot_doc: Value =
        serde_json::from_slice(&fs::read(&copilot_hook_path).unwrap()).unwrap();
    assert_eq!(copilot_doc["version"], 1);
    assert_eq!(copilot_doc["hooks"]["sessionStart"][0]["timeoutSec"], 3);
    let copilot_cmd = copilot_doc["hooks"]["sessionStart"][0]["bash"]
        .as_str()
        .unwrap();
    let copilot_out: Value = serde_json::from_slice(&run_hook(copilot_cmd, &bin_dir)).unwrap();
    assert!(
        copilot_out["additionalContext"]
            .as_str()
            .unwrap()
            .starts_with("Teatime CLI is available.")
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&run_hook(copilot_cmd, &empty_bin)).unwrap(),
        json!({})
    );
    assert_eq!(
        fs::read(&user_copilot_hook).unwrap(),
        b"{\"version\":1,\"hooks\":{}}\n"
    );
    assert_eq!(call(&["--agent", "copilot"], 0)["status"], "unchanged");
    assert_eq!(
        call(&["--agent", "copilot", "--check"], 0)["status"],
        "unchanged"
    );

    // 3. Gemini CLI (`~/.gemini/skills` + `~/.gemini/settings.json`, coexisting with Antigravity)
    assert_eq!(
        call(&["--agent", "gemini", "--check"], 3)["status"],
        "missing"
    );
    let gemini_settings = fixture.0.join(".gemini/settings.json");
    fs::create_dir_all(fixture.0.join(".gemini")).unwrap();
    fs::write(
        &gemini_settings,
        serde_json::to_vec(&json!({"theme": "Default"})).unwrap(),
    )
    .unwrap();
    let gemini = call(&["--agent", "gemini"], 0);
    assert_eq!(gemini["status"], "installed");
    assert!(fixture.0.join(".gemini/skills/teatime/SKILL.md").is_file());
    assert!(!fixture.0.join(".gemini/config").exists());
    let gemini_doc: Value = serde_json::from_slice(&fs::read(&gemini_settings).unwrap()).unwrap();
    assert_eq!(gemini_doc["theme"], "Default");
    let gemini_handler = &gemini_doc["hooks"]["SessionStart"][0]["hooks"][0];
    assert_eq!(gemini_handler["name"], "teatime");
    assert_eq!(gemini_handler["timeout"], 3000);
    let gemini_cmd = gemini_handler["command"].as_str().unwrap();
    let gemini_out: Value = serde_json::from_slice(&run_hook(gemini_cmd, &bin_dir)).unwrap();
    assert_eq!(
        gemini_out["hookSpecificOutput"]["hookEventName"],
        "SessionStart"
    );
    assert!(
        gemini_out["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap()
            .starts_with("Teatime CLI is available.")
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&run_hook(gemini_cmd, &empty_bin)).unwrap(),
        json!({})
    );
    assert_eq!(call(&["--agent", "gemini"], 0)["status"], "unchanged");
    assert_eq!(
        call(&["--agent", "gemini", "--check"], 0)["status"],
        "unchanged"
    );

    // 4. Cursor (`~/.cursor/skills` + `~/.cursor/hooks.json`)
    assert_eq!(
        call(&["--agent", "cursor", "--check"], 3)["status"],
        "missing"
    );
    let cursor_dir = fixture.0.join(".cursor");
    let cursor_hooks = cursor_dir.join("hooks.json");
    fs::create_dir_all(&cursor_dir).unwrap();
    let cursor_unrelated = json!({"command": "~/.cursor/hooks/custom.sh"});
    fs::write(
        &cursor_hooks,
        serde_json::to_vec(&json!({
            "version": 1,
            "hooks": {
                "sessionStart": [cursor_unrelated],
                "preToolUse": []
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let cursor = call(&["--agent", "cursor"], 0);
    assert_eq!(cursor["status"], "installed");
    assert!(cursor_dir.join("skills/teatime/SKILL.md").is_file());
    let cursor_doc: Value = serde_json::from_slice(&fs::read(&cursor_hooks).unwrap()).unwrap();
    assert_eq!(cursor_doc["version"], 1);
    assert_eq!(cursor_doc["hooks"]["sessionStart"][0], cursor_unrelated);
    assert_eq!(cursor_doc["hooks"]["preToolUse"], json!([]));
    let cursor_cmd = cursor_doc["hooks"]["sessionStart"][1]["command"]
        .as_str()
        .unwrap();
    let cursor_out: Value = serde_json::from_slice(&run_hook(cursor_cmd, &bin_dir)).unwrap();
    assert!(
        cursor_out["additional_context"]
            .as_str()
            .unwrap()
            .starts_with("Teatime CLI is available.")
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&run_hook(cursor_cmd, &empty_bin)).unwrap(),
        json!({})
    );
    assert_eq!(call(&["--agent", "cursor"], 0)["status"], "unchanged");
    assert_eq!(
        call(&["--agent", "cursor", "--check"], 0)["status"],
        "unchanged"
    );

    // Drift detection & in-place update for Cursor hook
    fs::write(
        &cursor_hooks,
        serde_json::to_vec(&json!({
            "version": 1,
            "hooks": {
                "sessionStart": [
                    cursor_unrelated,
                    {"command": "echo 'Teatime CLI is available.'", "timeout": 1}
                ]
            }
        }))
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        call(&["--agent", "cursor", "--check"], 3)["status"],
        "outdated"
    );
    assert_eq!(call(&["--agent", "cursor"], 0)["status"], "updated");
    let cursor_after: Value = serde_json::from_slice(&fs::read(&cursor_hooks).unwrap()).unwrap();
    assert_eq!(
        cursor_after["hooks"]["sessionStart"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        cursor_after["hooks"]["sessionStart"][1]["command"],
        cursor_cmd
    );

    // Reject unsupported Cursor schema version and duplicate Teatime hooks without overwriting.
    for invalid_cursor in [
        b"{\"version\":2,\"hooks\":{}}".as_slice(),
        b"{\"version\":1,\"hooks\":{\"sessionStart\":[{\"command\":\"echo 'Teatime CLI is available.'\"},{\"command\":\"echo 'Teatime CLI is available.'\"}]}}".as_slice(),
    ] {
        fs::write(&cursor_hooks, invalid_cursor).unwrap();
        let failed = fixture
            .command(&["--json", "skill", "setup", "--agent", "cursor"])
            .env("HOME", &fixture.0)
            .output()
            .unwrap();
        assert!(!failed.status.success(), "{failed:?}");
        assert_eq!(fs::read(&cursor_hooks).unwrap(), invalid_cursor);
    }

    // 5. Generic Open Agent Skills (`agents` -> `~/.agents/skills`, hooks skipped)
    assert_eq!(
        call(&["--agent", "agents", "--check"], 3)["status"],
        "missing"
    );
    assert!(!fixture.0.join(".agents").exists());
    let agents = call(&["--agent", "agents"], 0);
    assert_eq!(agents["agent"], "agents");
    assert_eq!(agents["status"], "installed");
    assert_eq!(agents["hooks"]["status"], "skipped");
    assert!(agents["hooks"]["path"].is_null());
    assert!(fixture.0.join(".agents/skills/teatime/SKILL.md").is_file());
    assert!(!fixture.0.join(".codex").exists());
    assert_eq!(
        call(&["--agent", "agents", "--check"], 0)["status"],
        "unchanged"
    );
}

#[test]
fn lua_layers_override_json_with_exact_binding_provenance() {
    let fixture = Fixture::new();
    let folder = fixture.0.join("config/teatime");
    fs::create_dir_all(&folder).unwrap();
    let json_path = folder.join("config.json");
    fs::write(
        &json_path,
        r#"{
        "version": 2,
        "terminal": { "font_size": 14, "line_height": 1.5 },
        "keybindings": { "bindings": [
            {"keys":"Control+J","action":"client.tab.next"},
            {"keys":"Ctrl+K","action":"client.tab.previous"}
        ]}
    }"#,
    )
    .unwrap();
    let lua = folder.join("init.lua");
    fs::write(&lua, concat!(
        "teatime.config { terminal = { font_size = 18 } }\n",
        "teatime.bind { keys = 'Ctrl+J', action = 'pane.split', args = { direction = 'right' } }\n",
        "local bind = teatime.bind\n",
        "bind { keys = 'Alt+J', action = 'client.tab.new' }\n",
        "teatime.bind { keys = 'F11', action = 'client.window.fullscreen', enabled = false }\n",
        "teatime.remote { label = 'Dev', host = 'dev@example.com' }\n",
        "local palette = {}\n",
        "for i = 1, 16 do palette[i] = '#112233' end\n",
        "teatime.theme { name = 'Script', palette = palette, background = '#000000', foreground = '#FFFFFF', cursor = '#00FF00', selection = '#FF0000' }\n",
        "teatime.config { appearance = { dark_theme = 'Script' } }\n",
    )).unwrap();
    let output = fixture.call(&["config", "show"]);
    assert!(output.status.success(), "{output:?}");
    let effective: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(effective["terminal"]["font_size"].as_f64(), Some(18.0));
    assert_eq!(effective["terminal"]["line_height"], 1.5);
    assert_eq!(effective["remote_hosts"][0]["label"], "Dev");
    assert_eq!(effective["appearance"]["dark_theme"], "Script");

    let output = fixture.call(&["config", "list-bindings", "--json"]);
    assert!(output.status.success(), "{output:?}");
    let bindings: Vec<serde_json::Value> = serde_json::from_slice(&output.stdout).unwrap();
    let find = |key| bindings.iter().find(|row| row["keys"] == key);
    assert!(find("F11").is_none());
    assert!(find("Control+J").is_none());
    assert_eq!(find("Ctrl+J").unwrap()["args"]["direction"], "right");
    assert_eq!(
        find("Ctrl+J").unwrap()["source"]["path"],
        lua.to_str().unwrap()
    );
    assert_eq!(find("Ctrl+J").unwrap()["source"]["line"], 2);
    assert_eq!(find("Alt+J").unwrap()["source"]["line"], 4);
    assert_eq!(find("Ctrl+K").unwrap()["source"]["line"], 6);

    let output = fixture.call(&["config", "set", "terminal.font_size", "20"]);
    assert!(output.status.success(), "{output:?}");
    let base: serde_json::Value = serde_json::from_slice(&fs::read(json_path).unwrap()).unwrap();
    assert_eq!(base["terminal"]["font_size"].as_f64(), Some(20.0));
    assert_eq!(base["keybindings"]["bindings"][0]["keys"], "Control+J");
    assert_eq!(base["custom_themes"].as_array().unwrap().len(), 0);
    fs::remove_file(lua).unwrap();
    let output = fixture.call(&["config", "show"]);
    let effective: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(effective["terminal"]["font_size"].as_f64(), Some(20.0));
}

#[tokio::test]
async fn unsafe_or_invalid_lua_is_rejected_with_active_session_intact() {
    let fixture = Fixture::new();
    let socket = fixture.0.join("control.sock");
    let socket = socket.to_str().unwrap();
    let mut server = Server(
        fixture
            .command(&["--socket", socket, "server", "run", "--scrollback", "300"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    timeout(WAIT, async {
        while !std::path::Path::new(socket).exists() {
            assert!(server.0.try_wait().unwrap().is_none());
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let create = fixture.call(&["--socket", socket, "new", "lua-survivor"]);
    assert!(create.status.success(), "{create:?}");
    let original = fixture.call(&["--socket", socket, "list"]).stdout;
    assert!(original.starts_with(b"lua-survivor\t"));

    let folder = fixture.0.join("config/teatime");
    fs::create_dir_all(&folder).unwrap();
    let lua = folder.join("init.lua");
    for (script, message) in [
        ("-- comment\nteatime.config { )", "init.lua:2"),
        (
            "\nteatime.config { terminal = { font_size = 100 } }",
            "init.lua:2: opacity",
        ),
        (
            "\nteatime.bind { keys = 'A', action = 'client.tab.next' }",
            "init.lua:2: single-key",
        ),
        (
            "\nteatime.bind { keys = 'Ctrl+A', action = 'unknown' }",
            "init.lua:2",
        ),
        ("while true do end", "instruction limit exceeded"),
        ("local s = 'x'; for i = 1, 25 do s = s .. s end", "memory"),
        ("assert = function() end", "globals are read-only"),
        ("teatime.bind = function() end", "globals are read-only"),
        ("os.execute('exit')", "nil value"),
        (
            "local t = {}; t.terminal = t; teatime.config(t)",
            "too deeply nested or cyclic",
        ),
    ] {
        fs::write(&lua, script).unwrap();
        let mut command = tokio::process::Command::from(fixture.command(&["config", "validate"]));
        command.kill_on_drop(true);
        let output = timeout(WAIT, command.output()).await.unwrap().unwrap();
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success() && error.contains(message),
            "{script}: {error}"
        );
        let sessions = fixture.call(&["--socket", socket, "list"]);
        assert!(sessions.status.success());
        assert_eq!(sessions.stdout, original);
    }
    fs::write(&lua, "teatime.config { terminal = { font_size = 19 } }").unwrap();
    assert!(fixture.call(&["config", "validate"]).status.success());
    assert!(
        fixture
            .call(&["--socket", socket, "server", "stop"])
            .status
            .success()
    );
}

#[test]
fn external_migrations_preview_and_apply_the_same_validated_candidate() {
    for (source, input, supported, skipped) in [
        ("tmux", include_str!("fixtures/config/tmux.conf"), 8, 1),
        (
            "ghostty",
            include_str!("fixtures/config/ghostty.config"),
            6,
            2,
        ),
        ("herd", include_str!("fixtures/config/herdr.toml"), 7, 2),
    ] {
        let fixture = Fixture::new();
        let file = fixture.0.join("source");
        fs::write(&file, input).unwrap();
        fs::create_dir(fixture.0.join("themes")).unwrap();
        fs::write(
            fixture.0.join("themes/Example"),
            "background = #334455\npalette = 4=#445566\n",
        )
        .unwrap();
        let file = file.to_str().unwrap();
        let output = fixture.call(&[
            "config",
            "migrate",
            source,
            "--file",
            file,
            "--dry-run",
            "--json",
        ]);
        assert!(output.status.success(), "{output:?}");
        assert!(!fixture.0.join("config").exists());
        let preview: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let report = preview["migration"]["entries"].as_array().unwrap();
        assert_eq!(
            report
                .iter()
                .filter(|row| row.get("reason").is_none())
                .count(),
            supported,
            "{report:?}"
        );
        assert_eq!(
            report
                .iter()
                .filter(|row| row.get("reason").is_some())
                .count(),
            skipped,
            "{report:?}"
        );
        assert!(
            report
                .windows(2)
                .all(|pair| pair[0]["line"].as_u64() <= pair[1]["line"].as_u64())
        );
        let config = &preview["migration"]["config"];
        match source {
            "tmux" => {
                assert_eq!(config["keybindings"]["prefix"], "Ctrl+A");
                assert_eq!(config["terminal"]["scrollback_lines"], 12000);
                assert_eq!(config["terminal"]["mouse_reporting"], false);
                assert_eq!(
                    config["keybindings"]["bindings"][0]["args"]["direction"],
                    "right"
                );
                assert_eq!(config["keybindings"]["bindings"][4]["enabled"], false);
            }
            "ghostty" => {
                assert_eq!(config["terminal"]["font_size"].as_f64(), Some(17.0));
                assert_eq!(config["terminal"]["font_family"], "DejaVu Sans Mono");
                assert!((config["appearance"]["opacity"].as_f64().unwrap() - 0.81).abs() < 0.001);
                assert_eq!(config["appearance"]["interface"], "glass");
                assert_eq!(config["custom_themes"][0]["background"], "#334455");
                assert_eq!(config["custom_themes"][0]["palette"][4], "#123456");
                assert_eq!(config["keybindings"]["bindings"][0]["keys"], "Ctrl+G Right");
            }
            _ => {
                assert_eq!(config["terminal"]["mouse_reporting"], false);
                assert_eq!(config["keybindings"]["prefix"], "Ctrl+Space");
                let bindings = config["keybindings"]["bindings"].as_array().unwrap();
                assert!(bindings.iter().any(|entry| entry["keys"] == "Alt+H"));
                assert!(bindings.iter().any(
                    |entry| entry["keys"] == "Prefix -" && entry["args"]["direction"] == "down"
                ));
            }
        }
        let output = fixture.call(&["config", "migrate", source, "--file", file]);
        assert!(output.status.success(), "{output:?}");
        let actual: serde_json::Value =
            serde_json::from_slice(&fixture.call(&["config", "show"]).stdout).unwrap();
        assert_eq!(actual, *config);
    }
}

#[test]
fn tailscale_transport_keeps_node_auth_and_the_local_socket_boundary() {
    use std::os::unix::fs::PermissionsExt as _;

    let fixture = Fixture::new();
    let _guard = StopOnDrop(&fixture);
    assert!(fixture.call(&["server", "start"]).status.success());
    // Propagate only the fields used for node status and intercept the SSH adapter before
    // contacting any external service.
    let directory = fixture.0.join("bin");
    fs::create_dir(&directory).unwrap();
    let tool = directory.join("tailscale");
    fs::write(&tool, r#"#!/bin/sh
set -eu
case "$1" in
    status)
        [ "$2" = "--json" ] && [ "$3" = "--peers=false" ]
        printf '%s\n' '{"BackendState":"Running","Self":{"DNSName":"desktop.example.ts.net.","Online":true},"TailscaleIPs":["100.64.0.5"]}'
        exit
        ;;
    set)
        case "$2" in --ssh=true|--ssh=false) exit 0 ;; esac
        exit 1
        ;;
    login) exit 0 ;;
    ssh) shift ;;
    *) exit 2 ;;
esac
target="$1"
shift
[ "$1" = -F ] && [ "$2" = /dev/null ] || exit 2
shift 2
host_key=0
global=0
public=0
no_forward=0
while [ "$#" -gt 0 ]; do
    case "$1" in
        -a) no_forward=1; shift ;;
        -T) shift ;;
        -o)
            case "$2" in
                StrictHostKeyChecking=yes) host_key=1 ;;
                GlobalKnownHostsFile=/dev/null) global=1 ;;
                PubkeyAuthentication=no) public=1 ;;
            esac
            shift 2 ;;
        --) shift; break ;;
        *) exit 2 ;;
    esac
done
[ "$host_key$global$public$no_forward" = 1111 ] && [ "$#" = 1 ] || exit 2
if [ "$target" != 'tester@allowed.example.ts.net' ]; then
    echo 'Permission denied (tailnet policy).' >&2
    exit 255
fi
exec "$TEST_TEATIME" proxy
"#).unwrap();
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o700)).unwrap();
    let path = format!(
        "{}:{}",
        directory.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let call = |args: &[&str]| {
        fixture
            .command(args)
            .env("PATH", &path)
            .env("TEST_TEATIME", env!("CARGO_BIN_EXE_teatime"))
            .output()
            .unwrap()
    };
    let node = call(&["server", "tailscale", "status", "--json"]);
    assert!(node.status.success(), "{node:?}");
    let status: serde_json::Value = serde_json::from_slice(&node.stdout).unwrap();
    assert_eq!(status["online"], true);
    for action in ["enable", "disable", "auth"] {
        let output = call(&["server", "tailscale", action]);
        assert!(output.status.success(), "{output:?}");
    }
    let add = call(&[
        "remote",
        "add",
        "lab",
        "tailscale://tester@allowed.example.ts.net",
    ]);
    assert!(add.status.success(), "{add:?}");
    let list = call(&["remote", "list", "--json"]);
    let hosts: serde_json::Value = serde_json::from_slice(&list.stdout).unwrap();
    assert_eq!(hosts[0]["label"], "lab");
    let probe = call(&["remote", "test", "lab", "--json"]);
    assert!(probe.status.success(), "{probe:?}");
    let denied = call(&["remote", "test", "tailscale://tester@denied.example.ts.net"]);
    assert!(!denied.status.success());
    assert!(
        String::from_utf8_lossy(&denied.stderr).contains("Permission denied (tailnet policy).")
    );
    assert!(call(&["remote", "remove", "lab"]).status.success());
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
fn build_static_version_elf(arch: &str, version_line: &str) -> Vec<u8> {
    let msg = format!("{version_line}\n");
    let msg_bytes = msg.as_bytes();
    let (machine, code): (u16, Vec<u8>) = match arch {
        "x86_64" => {
            let mut c = Vec::new();
            c.extend_from_slice(&[0x48, 0xc7, 0xc0, 0x01, 0x00, 0x00, 0x00]); // mov rax, 1
            c.extend_from_slice(&[0x48, 0xc7, 0xc7, 0x01, 0x00, 0x00, 0x00]); // mov rdi, 1
            c.extend_from_slice(&[0x48, 0x8d, 0x35, 0x15, 0x00, 0x00, 0x00]); // lea rsi, [rip+21]
            c.extend_from_slice(&[0x48, 0xc7, 0xc2]);
            c.extend_from_slice(&(msg_bytes.len() as u32).to_le_bytes()); // mov rdx, len
            c.extend_from_slice(&[0x0f, 0x05]); // syscall
            c.extend_from_slice(&[0x48, 0xc7, 0xc0, 0x3c, 0x00, 0x00, 0x00]); // mov rax, 60
            c.extend_from_slice(&[0x48, 0x31, 0xff]); // xor rdi, rdi
            c.extend_from_slice(&[0x0f, 0x05]); // syscall
            (62, c)
        }
        "aarch64" => {
            let len_imm = u32::try_from(msg_bytes.len()).unwrap();
            let insns: [u32; 8] = [
                0xd280_0020,                  // mov x0, #1
                0x1000_00e1,                  // adr x1, #28
                0xd280_0002 | (len_imm << 5), // mov x2, #len
                0xd280_0808,                  // mov x8, #64 (SYS_write)
                0xd400_0001,                  // svc #0
                0xd280_0000,                  // mov x0, #0
                0xd280_0ba8,                  // mov x8, #93 (SYS_exit)
                0xd400_0001,                  // svc #0
            ];
            let mut c = Vec::with_capacity(32);
            for insn in insns {
                c.extend_from_slice(&insn.to_le_bytes());
            }
            (183, c)
        }
        other => panic!("unsupported test arch: {other}"),
    };
    let vaddr = 0x0040_0000u64;
    let entry = vaddr + 64 + 56;
    let total_size = (64 + 56 + code.len() + msg_bytes.len()) as u64;

    let mut ehdr = [0u8; 64];
    ehdr[0..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
    ehdr[16..18].copy_from_slice(&2u16.to_le_bytes()); // ET_EXEC
    ehdr[18..20].copy_from_slice(&machine.to_le_bytes());
    ehdr[20..24].copy_from_slice(&1u32.to_le_bytes());
    ehdr[24..32].copy_from_slice(&entry.to_le_bytes());
    ehdr[32..40].copy_from_slice(&64u64.to_le_bytes()); // e_phoff
    ehdr[52..54].copy_from_slice(&64u16.to_le_bytes()); // e_ehsize
    ehdr[54..56].copy_from_slice(&56u16.to_le_bytes()); // e_phentsize
    ehdr[56..58].copy_from_slice(&1u16.to_le_bytes()); // e_phnum

    let mut phdr = [0u8; 56];
    phdr[0..4].copy_from_slice(&1u32.to_le_bytes()); // PT_LOAD
    phdr[4..8].copy_from_slice(&5u32.to_le_bytes()); // PF_R | PF_X
    phdr[8..16].copy_from_slice(&0u64.to_le_bytes()); // p_offset
    phdr[16..24].copy_from_slice(&vaddr.to_le_bytes()); // p_vaddr
    phdr[24..32].copy_from_slice(&vaddr.to_le_bytes()); // p_paddr
    phdr[32..40].copy_from_slice(&total_size.to_le_bytes()); // p_filesz
    phdr[40..48].copy_from_slice(&total_size.to_le_bytes()); // p_memsz
    phdr[48..56].copy_from_slice(&0x1000u64.to_le_bytes()); // p_align

    let mut out = Vec::with_capacity(total_size as usize);
    out.extend_from_slice(&ehdr);
    out.extend_from_slice(&phdr);
    out.extend_from_slice(&code);
    out.extend_from_slice(msg_bytes);
    out
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[test]
fn remote_install_requires_consent_and_checks_the_upload_before_replacing_the_binary() {
    use std::os::unix::fs::PermissionsExt as _;

    let fixture = Fixture::new();
    let directory = fixture.0.join("bin");
    let remote_home = fixture.0.join("remote-home");
    fs::create_dir(&directory).unwrap();
    fs::create_dir(&remote_home).unwrap();

    // BusyBox-strict `mv` wrapper that rejects GNU `-T`.
    let mv_tool = directory.join("mv");
    fs::write(
        &mv_tool,
        r#"#!/bin/sh
set -eu
for arg do
    case "$arg" in
        -T|-*T*) echo 'mv: unrecognized option -T' >&2; exit 1 ;;
    esac
done
exec /bin/mv "$@"
"#,
    )
    .unwrap();
    fs::set_permissions(&mv_tool, fs::Permissions::from_mode(0o700)).unwrap();

    let tool = directory.join("ssh");
    fs::write(
        &tool,
        r#"#!/bin/sh
set -eu
echo called >> "$TEST_HOME/ssh.log"
no_forward=0
while [ "$1" != -- ]; do
    case "$1" in
        -a) no_forward=1; shift ;;
        -T) shift ;;
        -o) shift 2 ;;
        *) exit 2 ;;
    esac
done
[ "$no_forward" = 1 ]
shift
[ "$1" = 'tester@remote.test' ]
shift
export HOME="$TEST_HOME"
case "$TEST_MODE" in
    corrupt)
        printf corrupted | /bin/sh -c "$1"
        ;;
    interrupt)
        # Send partial upload then fail mid-stream, simulating a dropped connection.
        head -c 32 | /bin/sh -c "$1"
        ;;
    glibc)
        echo "/lib/x86_64-linux-gnu/libc.so.6: version 'GLIBC_2.39' not found" >&2
        echo 'Failed to execute uploaded Teatime executable' >&2
        exit 1
        ;;
    *)
        exec /bin/sh -c "$1"
        ;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o700)).unwrap();

    let small_binary = fixture.0.join("teatime");
    let source = fixture.0.join("version.c");
    fs::write(
        &source,
        format!(
            "#include <stdio.h>\nint main(void) {{ puts(\"teatime fixture protocol {VERSION}\"); }}\n",
        ),
    )
    .unwrap();
    let compiler = Command::new("cc")
        .arg(&source)
        .arg("-o")
        .arg(&small_binary)
        .output()
        .unwrap();
    assert!(compiler.status.success(), "{compiler:?}");

    let bad_proto_binary = fixture.0.join("teatime-bad-proto");
    let host_arch = if cfg!(target_arch = "x86_64") {
        "x86_64"
    } else {
        "aarch64"
    };
    fs::write(
        &bad_proto_binary,
        build_static_version_elf(host_arch, "teatime fixture protocol 999"),
    )
    .unwrap();
    fs::set_permissions(&bad_proto_binary, fs::Permissions::from_mode(0o755)).unwrap();

    let path = format!(
        "{}:{}",
        directory.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let call = |bin: &PathBuf, options: &[&str], mode: &str| {
        fixture
            .command(&[
                "remote",
                "install",
                "tester@remote.test",
                "--binary",
                bin.to_str().unwrap(),
            ])
            .args(options)
            .env("PATH", &path)
            .env("TEST_HOME", &remote_home)
            .env("TEST_MODE", mode)
            .output()
            .unwrap()
    };

    // Consent required before any SSH call.
    let denied = call(&small_binary, &[], "normal");
    assert!(!denied.status.success() && String::from_utf8_lossy(&denied.stderr).contains("--yes"));
    assert!(!remote_home.join("ssh.log").exists());

    // Explicit --binary succeeds in a single SSH round-trip (no pre-upload probe)
    // and passes BusyBox-strict `mv` (no `-T`).
    let output = call(&small_binary, &["--yes", "--json"], "normal");
    assert!(output.status.success(), "{output:?}");
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["installed"], true);
    assert_eq!(report["arch"], host_arch);
    assert_eq!(report["sha256"].as_str().unwrap().len(), 64);
    assert_eq!(
        fs::read_to_string(remote_home.join("ssh.log"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    let installed = remote_home.join(".local/bin/teatime");
    assert_eq!(
        fs::read(&installed).unwrap(),
        fs::read(&small_binary).unwrap()
    );

    // Checksum failure leaves previous executable intact and usable.
    let corrupted = call(&small_binary, &["--yes"], "corrupt");
    assert!(!corrupted.status.success(), "{corrupted:?}");
    assert!(
        String::from_utf8_lossy(&corrupted.stderr).contains("checksum mismatch"),
        "{corrupted:?}"
    );
    assert_eq!(
        fs::read(&installed).unwrap(),
        fs::read(&small_binary).unwrap()
    );
    assert_eq!(
        fs::read_dir(installed.parent().unwrap()).unwrap().count(),
        1
    );
    let still_works = Command::new(&installed).arg("--version").output().unwrap();
    assert!(still_works.status.success());

    // Interrupted upload leaves previous executable intact and usable with no stray temp files.
    let interrupted = call(&small_binary, &["--yes"], "interrupt");
    assert!(!interrupted.status.success(), "{interrupted:?}");
    assert_eq!(
        fs::read(&installed).unwrap(),
        fs::read(&small_binary).unwrap()
    );
    assert_eq!(
        fs::read_dir(installed.parent().unwrap()).unwrap().count(),
        1
    );

    // Protocol mismatch leaves previous executable intact and usable.
    let bad_proto = call(&bad_proto_binary, &["--yes"], "normal");
    assert!(!bad_proto.status.success(), "{bad_proto:?}");
    assert!(
        String::from_utf8_lossy(&bad_proto.stderr).contains("Incompatible Teatime executable"),
        "{bad_proto:?}"
    );
    assert_eq!(
        fs::read(&installed).unwrap(),
        fs::read(&small_binary).unwrap()
    );
    assert_eq!(
        fs::read_dir(installed.parent().unwrap()).unwrap().count(),
        1
    );

    // Remote GLIBC failure on a dynamic binary surfaces static-payload hint.
    let glibc_err = call(&small_binary, &["--yes"], "glibc");
    assert!(!glibc_err.status.success(), "{glibc_err:?}");
    let glibc_stderr = String::from_utf8_lossy(&glibc_err.stderr);
    assert!(glibc_stderr.contains("GLIBC_2.39"), "{glibc_stderr}");
    assert!(
        glibc_stderr.contains("make static-release"),
        "{glibc_stderr}"
    );
    assert!(
        glibc_stderr.contains("bundled static payload"),
        "{glibc_stderr}"
    );

    // Refuses a directory at ~/.local/bin/teatime without leaving temp files behind.
    fs::remove_file(&installed).unwrap();
    fs::create_dir(&installed).unwrap();
    let dir_err = call(&small_binary, &["--yes"], "normal");
    assert!(!dir_err.status.success(), "{dir_err:?}");
    assert!(
        String::from_utf8_lossy(&dir_err.stderr).contains("Cannot replace directory"),
        "{dir_err:?}"
    );
    assert!(installed.is_dir());
    assert_eq!(
        fs::read_dir(installed.parent().unwrap()).unwrap().count(),
        1
    );
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[test]
fn remote_install_auto_selects_bundled_and_checkout_static_payloads() {
    use std::os::unix::fs::PermissionsExt as _;

    let fixture = Fixture::new();
    let tools = fixture.0.join("tools");
    let remote_home = fixture.0.join("remote-home");
    let prefix = fixture.0.join("prefix");
    let prefix_bin = prefix.join("bin");
    let libexec = prefix.join("libexec/teatime");
    fs::create_dir_all(&tools).unwrap();
    fs::create_dir_all(&remote_home).unwrap();
    fs::create_dir_all(&prefix_bin).unwrap();
    fs::create_dir_all(&libexec).unwrap();

    // Place a copy of the test binary outside `target/` so ../libexec/teatime/
    // and checkout fallback paths are completely isolated from the repo target/.
    let installed_cli = prefix_bin.join("teatime");
    fs::copy(env!("CARGO_BIN_EXE_teatime"), &installed_cli).unwrap();
    fs::set_permissions(&installed_cli, fs::Permissions::from_mode(0o755)).unwrap();

    let host_arch = if cfg!(target_arch = "x86_64") {
        "x86_64"
    } else {
        "aarch64"
    };
    let foreign_arch = if host_arch == "x86_64" {
        "aarch64"
    } else {
        "x86_64"
    };

    let x64_bytes =
        build_static_version_elf("x86_64", &format!("teatime 0.1.15 protocol {VERSION}"));
    let arm_bytes =
        build_static_version_elf("aarch64", &format!("teatime 0.1.15 protocol {VERSION}"));
    fs::write(libexec.join("teatime-linux-x86_64"), &x64_bytes).unwrap();
    fs::write(libexec.join("teatime-linux-aarch64"), &arm_bytes).unwrap();

    // Fake uname returns controlled OS/machine for both probe and install checks.
    let uname_tool = tools.join("uname");
    fs::write(
        &uname_tool,
        r#"#!/bin/sh
set -eu
case "$1" in
    -s) printf '%s\n' "$TEST_UNAME_S" ;;
    -m) printf '%s\n' "$TEST_UNAME_M" ;;
    *) exec /bin/uname "$@" ;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(&uname_tool, fs::Permissions::from_mode(0o700)).unwrap();

    // BusyBox-strict mv wrapper.
    let mv_tool = tools.join("mv");
    fs::write(
        &mv_tool,
        r#"#!/bin/sh
set -eu
for arg do
    case "$arg" in
        -T|-*T*) echo 'mv: unrecognized option -T' >&2; exit 1 ;;
    esac
done
exec /bin/mv "$@"
"#,
    )
    .unwrap();
    fs::set_permissions(&mv_tool, fs::Permissions::from_mode(0o700)).unwrap();

    // Fake ssh that records every invocation and simulates native or foreign execution.
    let ssh_tool = tools.join("ssh");
    fs::write(
        &ssh_tool,
        format!(
            r#"#!/bin/sh
set -eu
echo called >> "$TEST_HOME/ssh.log"
while [ "$1" != -- ]; do
    case "$1" in
        -a|-T) shift ;;
        -o) shift 2 ;;
        *) exit 2 ;;
    esac
done
shift
[ "$1" = 'tester@remote.test' ]
shift
export HOME="$TEST_HOME"
if [ "$1" = 'uname -s && uname -m' ]; then
    exec /bin/sh -c "$1"
fi
if [ "$TEST_UNAME_M" = "{host_arch}" ]; then
    exec /bin/sh -c "$1"
fi
# Foreign architecture cannot be executed natively on this test host; run the
# real install checks up to --version and simulate a valid foreign --version.
script=$(printf '%s\n' "$1" | sed 's|description=\$("\$staged" --version)|description="teatime 0.1.15 protocol {VERSION}"|')
exec /bin/sh -c "$script"
"#
        ),
    )
    .unwrap();
    fs::set_permissions(&ssh_tool, fs::Permissions::from_mode(0o700)).unwrap();

    let path = format!(
        "{}:{}",
        tools.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let run_cli = |args: &[&str], uname_s: &str, uname_m: &str| {
        let _ = fs::remove_file(remote_home.join("ssh.log"));
        Command::new(&installed_cli)
            .args(args)
            .env("XDG_CONFIG_HOME", fixture.0.join("config"))
            .env("XDG_STATE_HOME", fixture.0.join("state"))
            .env("XDG_CACHE_HOME", fixture.0.join("cache"))
            .env("XDG_RUNTIME_DIR", &fixture.0)
            .env_remove("TEATIME_SOCKET")
            .env_remove("CARGO_TARGET_DIR")
            .env("PATH", &path)
            .env("TEST_HOME", &remote_home)
            .env("TEST_UNAME_S", uname_s)
            .env("TEST_UNAME_M", uname_m)
            .current_dir(&fixture.0)
            .output()
            .unwrap()
    };

    // 1. Native target arch: probes (1) + uploads matching bundled static payload (2).
    let out = run_cli(
        &["remote", "install", "tester@remote.test", "--yes", "--json"],
        "Linux",
        host_arch,
    );
    assert!(out.status.success(), "{out:?}");
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["arch"], host_arch);
    assert_eq!(
        fs::read_to_string(remote_home.join("ssh.log"))
            .unwrap()
            .lines()
            .count(),
        2
    );
    let expected_host_bytes = if host_arch == "x86_64" {
        &x64_bytes
    } else {
        &arm_bytes
    };
    assert_eq!(
        fs::read(remote_home.join(".local/bin/teatime")).unwrap(),
        *expected_host_bytes
    );

    // 2. Foreign target arch: probes (1) + uploads ONLY the matching foreign bundled payload (2).
    let out = run_cli(
        &["remote", "install", "tester@remote.test", "--yes", "--json"],
        "Linux",
        foreign_arch,
    );
    assert!(out.status.success(), "{out:?}");
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["arch"], foreign_arch);
    assert_eq!(
        fs::read_to_string(remote_home.join("ssh.log"))
            .unwrap()
            .lines()
            .count(),
        2
    );
    let expected_foreign_bytes = if foreign_arch == "x86_64" {
        &x64_bytes
    } else {
        &arm_bytes
    };
    assert_eq!(
        fs::read(remote_home.join(".local/bin/teatime")).unwrap(),
        *expected_foreign_bytes
    );

    // 3. Explicit --binary takes precedence over bundled payloads and skips the SSH probe.
    let override_bin = fixture.0.join("override-teatime");
    let override_bytes =
        build_static_version_elf(host_arch, &format!("teatime override protocol {VERSION}"));
    fs::write(&override_bin, &override_bytes).unwrap();
    let out = run_cli(
        &[
            "remote",
            "install",
            "tester@remote.test",
            "--binary",
            override_bin.to_str().unwrap(),
            "--yes",
            "--json",
        ],
        "Linux",
        host_arch,
    );
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        fs::read_to_string(remote_home.join("ssh.log"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    assert_eq!(
        fs::read(remote_home.join(".local/bin/teatime")).unwrap(),
        override_bytes
    );

    // 4. Unsupported remote OS / arch fails clearly before upload (only 1 SSH probe call).
    for (os, machine) in [("Darwin", "arm64"), ("Linux", "riscv64")] {
        let err = run_cli(
            &["remote", "install", "tester@remote.test", "--yes"],
            os,
            machine,
        );
        assert!(!err.status.success(), "{os}/{machine}: {err:?}");
        assert_eq!(
            fs::read_to_string(remote_home.join("ssh.log"))
                .unwrap()
                .lines()
                .count(),
            1
        );
    }

    // 5. Wrong-architecture bundled payload fails clearly before upload (only 1 SSH probe call).
    fs::write(
        libexec.join(format!("teatime-linux-{foreign_arch}")),
        expected_host_bytes,
    )
    .unwrap();
    let wrong_bundled = run_cli(
        &["remote", "install", "tester@remote.test", "--yes"],
        "Linux",
        foreign_arch,
    );
    assert!(!wrong_bundled.status.success(), "{wrong_bundled:?}");
    assert!(
        String::from_utf8_lossy(&wrong_bundled.stderr).contains("expected Linux"),
        "{wrong_bundled:?}"
    );
    assert_eq!(
        fs::read_to_string(remote_home.join("ssh.log"))
            .unwrap()
            .lines()
            .count(),
        1
    );

    // 6. Invalid --binary fails before any SSH call at all (0 SSH calls).
    let not_elf = fixture.0.join("not-elf");
    fs::write(&not_elf, b"#!/bin/sh\necho nope\n").unwrap();
    let bad_bin = run_cli(
        &[
            "remote",
            "install",
            "tester@remote.test",
            "--binary",
            not_elf.to_str().unwrap(),
            "--yes",
        ],
        "Linux",
        host_arch,
    );
    assert!(!bad_bin.status.success(), "{bad_bin:?}");
    assert!(!remote_home.join("ssh.log").exists());

    // 7. Removing bundled payloads falls back to checkout musl build under target/.
    fs::remove_dir_all(&libexec).unwrap();
    let checkout_musl = fixture.0.join(format!(
        "target/{host_arch}-unknown-linux-musl/release/teatime"
    ));
    fs::create_dir_all(checkout_musl.parent().unwrap()).unwrap();
    let checkout_bytes =
        build_static_version_elf(host_arch, &format!("teatime checkout protocol {VERSION}"));
    fs::write(&checkout_musl, &checkout_bytes).unwrap();
    let out = run_cli(
        &["remote", "install", "tester@remote.test", "--yes", "--json"],
        "Linux",
        host_arch,
    );
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        fs::read(remote_home.join(".local/bin/teatime")).unwrap(),
        checkout_bytes
    );

    // 8. Without bundled or checkout payloads, dynamic current_exe() fails before upload with hint.
    fs::remove_file(&checkout_musl).unwrap();
    let no_static = run_cli(
        &["remote", "install", "tester@remote.test", "--yes"],
        "Linux",
        host_arch,
    );
    assert!(!no_static.status.success(), "{no_static:?}");
    let stderr = String::from_utf8_lossy(&no_static.stderr);
    assert!(stderr.contains("make static-release"), "{stderr}");
    assert!(stderr.contains("--binary PATH"), "{stderr}");
    assert_eq!(
        fs::read_to_string(remote_home.join("ssh.log"))
            .unwrap()
            .lines()
            .count(),
        1
    );
}

#[tokio::test]
async fn list_falls_back_to_legacy_sessions_on_older_daemons() {
    use teatime_protocol::{
        ANSI_DISPLAY, FrameReader, Incoming, Message, SessionInfo, VERSION, write_frame,
    };
    use tokio::net::UnixListener;

    let fixture = Fixture::new();
    let socket = fixture.0.join("legacy.sock");
    let listener = UnixListener::bind(&socket).unwrap();

    let server = tokio::spawn(async move {
        for _ in 0..2 {
            let (stream, _) = listener.accept().await.unwrap();
            let (read, mut write) = stream.into_split();
            let mut reader = FrameReader::new(read, Incoming::Requests);
            let Some(Message::Hello { .. }) = reader.read().await.unwrap() else {
                panic!("expected Hello");
            };
            // Advertise only ANSI_DISPLAY (no SESSION_INFO).
            write_frame(
                &mut write,
                &Message::Welcome {
                    version: VERSION,
                    capabilities: ANSI_DISPLAY,
                },
            )
            .await
            .unwrap();
            assert_eq!(reader.read().await.unwrap(), Some(Message::List));
            write_frame(
                &mut write,
                &Message::Sessions(vec![SessionInfo {
                    name: "legacy-box".parse().unwrap(),
                    pid: 7777,
                }]),
            )
            .await
            .unwrap();
        }
    });

    let socket_arg = socket.to_str().unwrap().to_owned();
    let (json_out, tsv_out) = tokio::task::spawn_blocking(move || {
        let json_out = fixture.call(&["--socket", &socket_arg, "list", "--json"]);
        let tsv_out = fixture.call(&["--socket", &socket_arg, "list"]);
        (json_out, tsv_out)
    })
    .await
    .unwrap();
    server.await.unwrap();

    assert!(json_out.status.success(), "{json_out:?}");
    let rows: serde_json::Value = serde_json::from_slice(&json_out.stdout).unwrap();
    assert_eq!(
        rows,
        serde_json::json!([{ "name": "legacy-box", "pid": 7777 }])
    );

    assert!(tsv_out.status.success(), "{tsv_out:?}");
    assert_eq!(
        String::from_utf8_lossy(&tsv_out.stdout),
        "legacy-box\t7777\n"
    );
}

#[test]
fn cli_rename_updates_session_name_and_rejects_conflicts() {
    let fixture = Fixture::new();
    assert!(fixture.call(&["server", "start"]).status.success());
    assert!(fixture.call(&["new", "alpha"]).status.success());
    assert!(fixture.call(&["new", "beta"]).status.success());

    let conflict = fixture.call(&["rename", "alpha", "beta"]);
    assert!(!conflict.status.success());

    let renamed = fixture.call(&["rename", "alpha", "gamma", "--json"]);
    assert!(renamed.status.success(), "{renamed:?}");
    let payload: serde_json::Value = serde_json::from_slice(&renamed.stdout).unwrap();
    assert_eq!(payload["ok"], true);
    assert_eq!(payload["old"], "alpha");
    assert_eq!(payload["session"], "gamma");

    let listed = fixture.call(&["list"]);
    let text = String::from_utf8_lossy(&listed.stdout);
    assert!(!text.contains("alpha\t"), "{text}");
    assert!(text.contains("beta\t"), "{text}");
    assert!(text.contains("gamma\t"), "{text}");

    assert!(fixture.call(&["server", "stop"]).status.success());
}
