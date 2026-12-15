use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    time::Duration,
};

use sha2::{Digest, Sha256};
use tokio::{
    net::UnixStream,
    time::{Instant, sleep, timeout_at},
};

use crate::{action::Action, control::dispatch_on_stream, storage::Paths};

pub(super) struct Instance {
    pub(super) desktop_file: PathBuf,
    pub(super) control_socket: PathBuf,
}

impl Instance {
    pub(super) fn new(paths: &Paths, clients: &Path, server: &Path) -> Self {
        let server = resolved_path(server);
        let server_key = format!(
            "{:x}",
            Sha256::digest(server.as_os_str().as_encoded_bytes())
        );
        let desktop_file =
            resolved_path(&paths.state).join(format!("desktop-{}.json", &server_key[..32]));
        let desktop_key = format!(
            "{:x}",
            Sha256::digest(desktop_file.as_os_str().as_encoded_bytes())
        );
        Self {
            desktop_file,
            control_socket: clients.join(format!("desktop-{}.sock", &desktop_key[..32])),
        }
    }

    pub(super) async fn claim_or_open_window(&self, wait: Duration) -> io::Result<Option<File>> {
        let deadline = Instant::now() + wait;
        timeout_at(deadline, async {
            loop {
                match teatime_config::storage::lock(&self.desktop_file) {
                    Ok(lease) => return Ok(Some(lease)),
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                    Err(error) => return Err(error),
                }
                match UnixStream::connect(&self.control_socket).await {
                    Ok(stream) => {
                        // The GUI may have received the request even if its reply is lost.
                        dispatch_on_stream(stream, Action::WindowNew, wait).await?;
                        return Ok(None);
                    }
                    Err(error)
                        if matches!(
                            error.kind(),
                            io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                        ) => {}
                    Err(error) => return Err(error),
                }
                sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::TimedOut,
                "the running graphical Teatime did not respond in time",
            )
        })?
    }

    pub(super) fn migrate_layout(&self, legacy: &Path) -> io::Result<()> {
        if self.desktop_file.try_exists()? {
            return Ok(());
        }
        match fs::rename(legacy, &self.desktop_file) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }
}

pub(super) fn resolved_path(path: &Path) -> PathBuf {
    // Resolve aliases even when the daemon has not created its socket or directory.
    for ancestor in path.ancestors() {
        if let Ok(resolved) = ancestor.canonicalize()
            && let Ok(suffix) = path.strip_prefix(ancestor)
        {
            return if suffix.as_os_str().is_empty() {
                resolved
            } else {
                resolved.join(suffix)
            };
        }
    }
    path.to_owned()
}

#[cfg(test)]
mod tests {
    use std::{
        os::unix::fs::symlink,
        sync::{Arc, atomic::AtomicUsize},
    };

    use tokio::{net::UnixListener, runtime::Handle, sync::mpsc};

    use super::*;
    use crate::{
        control::{ClientMeta, ControlServer},
        storage::tests::Temp,
    };

    #[test]
    fn paths_follow_socket_aliases_and_isolate_servers() {
        let temp = Temp::new();
        let paths = temp.paths();
        let clients = temp.0.join("clients");
        let real = temp.0.join("daemon");
        let alias = temp.0.join("alias");
        fs::create_dir(&real).unwrap();
        symlink(&real, &alias).unwrap();

        let socket = real.join("control.sock");
        let first = Instance::new(&paths, &clients, &alias.join("control.sock"));
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let second = Instance::new(&paths, &clients, &socket);
        assert_eq!(first.desktop_file, second.desktop_file);
        assert_eq!(first.control_socket, second.control_socket);
        drop(listener);
        let other = Instance::new(&paths, &clients, &real.join("other.sock"));
        assert_ne!(first.desktop_file, other.desktop_file);
        assert_ne!(first.control_socket, other.control_socket);

        let isolated = Temp::new();
        let other_state = Instance::new(&isolated.paths(), &clients, &socket);
        assert_ne!(first.control_socket, other_state.control_socket);
    }

    #[tokio::test]
    async fn concurrent_launches_forward_during_startup_and_recover_after_owner_exit() {
        let temp = Temp::new();
        let instance = Instance::new(
            &temp.paths(),
            &temp.0.join("clients"),
            &temp.0.join("server.sock"),
        );
        let wait = Duration::from_secs(2);
        let lease = instance.claim_or_open_window(wait).await.unwrap().unwrap();
        crate::storage::private_dir(instance.control_socket.parent().unwrap()).unwrap();
        drop(UnixListener::bind(&instance.control_socket).unwrap());

        let serve = async {
            sleep(Duration::from_millis(50)).await;
            let (tx, mut rx) = mpsc::channel(2);
            let meta = Arc::new(ClientMeta {
                id: "gui-test".into(),
                label: None,
                windows: AtomicUsize::new(1),
                socket: instance.control_socket.clone(),
            });
            let server =
                ControlServer::start(&Handle::current(), meta, tx, Arc::new(|| {})).unwrap();
            for _ in 0..2 {
                let cmd = tokio::time::timeout(wait, rx.recv())
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(cmd.action, Action::WindowNew);
                cmd.reply.send(Ok(())).unwrap();
            }
            server
        };
        let (first, second, server) = tokio::join!(
            instance.claim_or_open_window(wait),
            instance.claim_or_open_window(wait),
            serve,
        );
        assert!(first.unwrap().is_none());
        assert!(second.unwrap().is_none());
        drop(server);
        drop(lease);
        assert!(instance.claim_or_open_window(wait).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn migrates_the_legacy_layout_once_and_preserves_a_scoped_layout() {
        let temp = Temp::new();
        let paths = temp.paths();
        let instance = Instance::new(&paths, &temp.0.join("clients"), &temp.0.join("server.sock"));
        let _lease = instance
            .claim_or_open_window(Duration::from_secs(1))
            .await
            .unwrap()
            .unwrap();
        let legacy = paths.desktop_file();
        fs::write(&legacy, "original layout").unwrap();
        instance.migrate_layout(&legacy).unwrap();
        assert_eq!(
            fs::read_to_string(&instance.desktop_file).unwrap(),
            "original layout"
        );
        assert!(!legacy.exists());

        fs::write(&legacy, "new legacy file").unwrap();
        instance.migrate_layout(&legacy).unwrap();
        assert_eq!(
            fs::read_to_string(&instance.desktop_file).unwrap(),
            "original layout"
        );
        assert_eq!(fs::read_to_string(&legacy).unwrap(), "new legacy file");
    }
}
