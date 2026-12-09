use std::{
    fs::{self, DirBuilder},
    os::unix::{fs::DirBuilderExt, process::ExitStatusExt},
    path::PathBuf,
    process::{Child, Command, Output, Stdio},
    sync::atomic::{AtomicU32, Ordering},
    time::Duration,
};

use teatime_protocol::{FrameReader, Incoming, Message, write_frame};
use tokio::time::{sleep, timeout};

const WAIT: Duration = Duration::from_secs(8);
static SERIAL: AtomicU32 = AtomicU32::new(0);

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        loop {
            let path = std::env::temp_dir().join(format!(
                "teatime-commands-{}-{}",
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

#[test]
fn cli_edits_and_validates_the_same_versioned_configuration() {
    let fixture = Fixture::new();
    assert!(fixture.call(&["--help"]).status.success());
    assert!(
        fixture
            .call(&["config", "set", "appearance.toolbar", "\"right\""])
            .status
            .success()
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
    assert_eq!(json["version"], 1);
    assert_eq!(json["appearance"]["toolbar"], "right");
    let file = fixture.0.join("juniper.json");
    assert!(
        fixture
            .call(&["config", "export-theme", "Juniper", file.to_str().unwrap()])
            .status
            .success()
    );
    assert!(file.is_file());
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
    assert!(fixture.call(&["kill", "bridge"]).status.success());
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
