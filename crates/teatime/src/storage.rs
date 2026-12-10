pub use teatime_config::storage::{Paths, private_dir};
#[cfg(feature = "gui")]
pub use teatime_config::storage::{read, write};

#[cfg(test)]
pub mod tests {
    #[cfg(feature = "gui")]
    use super::Paths;
    use std::{
        env,
        fs::{self, DirBuilder},
        io,
        os::unix::fs::DirBuilderExt,
        path::PathBuf,
        sync::atomic::{AtomicU32, Ordering},
    };
    static TEMP_ID: AtomicU32 = AtomicU32::new(0);
    pub struct Temp(pub PathBuf);

    impl Temp {
        pub fn new() -> Self {
            loop {
                let id = TEMP_ID.fetch_add(1, Ordering::Relaxed);
                let path =
                    env::temp_dir().join(format!("teatime-storage-{}-{id}", std::process::id()));
                match DirBuilder::new().mode(0o700).create(&path) {
                    Ok(()) => return Self(path),
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(error) => panic!("could not create fixture: {error}"),
                }
            }
        }

        #[cfg(feature = "gui")]
        pub fn paths(&self) -> Paths {
            Paths {
                config: self.0.join("config"),
                state: self.0.join("state"),
                cache: self.0.join("cache"),
            }
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}
