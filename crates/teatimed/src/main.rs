use std::{env, io, path::PathBuf, process::ExitCode};

use teatime_unix::default_socket;

const USAGE: &str = "Usage: teatimed [--foreground] [--socket PATH]";

#[tokio::main(worker_threads = 2)]
async fn main() -> ExitCode {
    let socket = match arguments() {
        Ok(Some(path)) => path,
        Ok(None) => return ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("teatimed: {error}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    tracing_subscriber::fmt()
        .with_writer(io::stderr)
        .with_ansi(false)
        .init();
    match teatimed::serve(&socket).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!(socket = %socket.display(), %error, "daemon failed");
            ExitCode::FAILURE
        }
    }
}

fn arguments() -> io::Result<Option<PathBuf>> {
    let mut args = env::args_os().skip(1);
    let mut socket = default_socket();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--foreground") => {}
            Some("--socket") => {
                socket = args.next().map(PathBuf::from).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "--socket requires a path")
                })?;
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
    Ok(Some(socket))
}
