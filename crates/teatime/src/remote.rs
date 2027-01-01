use std::{
    env,
    fs::OpenOptions,
    io::{self, Read, Seek},
    os::unix::fs::OpenOptionsExt as _,
    path::PathBuf,
    time::Duration,
};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use teatime_config::{lua::Layer, storage::Paths};
use teatime_protocol::{ATTACH_CAPABILITIES, Message, VERSION, invalid};
use tokio::{io::AsyncReadExt as _, process::Command};

use crate::{
    cli::{GlobalOptions, RemoteCommand, TailscaleCommand},
    client::{Client, Target},
    config::{Config, Remote, valid_remote_endpoint},
    transport::{Ssh, captured, safe_diagnostic},
};

// This command accepts only the caller's checked Linux architecture, SHA-256, and expected
// protocol number as interpolations. The program itself is transferred on stdin.
const INSTALL: &str = r#"
[ "$(uname -s)" = Linux ] && [ "$(uname -m)" = "$expected_arch" ] || {
    echo 'Remote host is not a compatible Linux target' >&2
    exit 1
}
umask 077
dir="$HOME/.local/bin"
mkdir -p "$dir"
staged=$(mktemp "$dir/.teatime-upload.XXXXXXXX")
trap 'rm -f -- "$staged"' EXIT
trap 'exit 1' HUP INT TERM
cat > "$staged"
actual=$(sha256sum < "$staged")
[ "${actual%% *}" = "$expected_hash" ] || {
    echo 'Teatime upload checksum mismatch' >&2
    exit 1
}
chmod 755 "$staged"
description=$("$staged" --version)
case "$description" in
    "teatime "*" protocol $expected_protocol") ;;
    *) echo 'Incompatible Teatime executable' >&2; exit 1 ;;
esac
mv -fT -- "$staged" "$dir/teatime"
"#;

pub async fn run(options: &GlobalOptions, command: RemoteCommand) -> io::Result<()> {
    reject_address_flags(options)?;
    if let RemoteCommand::Install {
        ref host,
        confirmed: false,
        ..
    } = command
    {
        return Err(invalid(format!(
            "installing on {} replaces ~/.local/bin/teatime on that host; rerun with --yes to confirm",
            safe_diagnostic(host),
        )));
    }
    let paths = Paths::discover()?;
    let base = Config::load_json(&paths)?;
    let layer = Layer::load(&paths)?;
    let effective = layer.apply(&base)?;
    match command {
        RemoteCommand::Add { label, host } => {
            if !valid_remote_endpoint(&host) {
                return Err(invalid(
                    "expected an SSH destination or tailscale:// destination",
                ));
            }
            if label == "local" || label.contains('/') || !crate::config::valid_host(&label) {
                return Err(invalid(
                    "expected a non-reserved remote label usable in HOST/SESSION",
                ));
            }
            let target = Target::remote(&host);
            if effective
                .remote_hosts
                .iter()
                .any(|entry| entry.label == label || Target::remote(&entry.host) == target)
            {
                return Err(invalid("remote label or destination already exists"));
            }
            let mut next = base.clone();
            next.remote_hosts.push(Remote {
                label: label.clone(),
                host: host.clone(),
            });
            layer.apply(&next)?;
            next.save(&paths, &base)?;
            print_result(
                options,
                json!({"label": label, "host": host}),
                &format!("Added {label} ({})", target.display_address()),
            )
        }
        RemoteCommand::List => {
            if options.json {
                println!("{}", serde_json::to_string_pretty(&effective.remote_hosts)?);
            } else {
                for remote in &effective.remote_hosts {
                    println!(
                        "{}\t{}",
                        remote.label,
                        Target::remote(&remote.host).display_address()
                    );
                }
            }
            Ok(())
        }
        RemoteCommand::Remove(label) => {
            let mut next = base.clone();
            let count = next.remote_hosts.len();
            next.remote_hosts.retain(|entry| entry.label != label);
            if count == next.remote_hosts.len() {
                return Err(invalid(
                    if effective
                        .remote_hosts
                        .iter()
                        .any(|entry| entry.label == label)
                    {
                        "that remote is defined in init.lua"
                    } else {
                        "unknown remote label"
                    },
                ));
            }
            let current = layer.apply(&next)?;
            if current
                .remote_hosts
                .iter()
                .any(|entry| entry.label == label)
            {
                return Err(invalid("that remote also has a declaration in init.lua"));
            }
            next.save(&paths, &base)?;
            print_result(
                options,
                json!({"removed": label}),
                &format!("Removed {}", safe_diagnostic(&label)),
            )
        }
        RemoteCommand::Test(address) => {
            let target = destination(&address, &effective)?;
            let mut client =
                Client::connect_with_timeout(&target, ATTACH_CAPABILITIES, options.timeout).await?;
            client.send(Message::List).await?;
            let Message::Sessions(sessions) = client.receive().await? else {
                return Err(invalid("expected a remote session list"));
            };
            let address = target.display_address();
            print_result(
                options,
                json!({"server": address, "protocol_version": VERSION, "sessions": sessions.len()}),
                &format!(
                    "{address} negotiated protocol {VERSION} ({} sessions)",
                    sessions.len()
                ),
            )
        }
        RemoteCommand::Install {
            host,
            binary,
            enable_service,
            ..
        } => {
            let target = destination(&host, &effective)?;
            let ssh = target
                .ssh()
                .ok_or_else(|| invalid("remote install requires an SSH destination"))?;
            let binary = binary.map_or_else(env::current_exe, Ok)?;
            let sha256 = deploy(ssh, binary, enable_service, options.timeout).await?;
            print_result(
                options,
                json!({"installed": true, "server": target.display_address(), "sha256": sha256, "service_enabled": enable_service}),
                &format!(
                    "Installed and verified Teatime on {}",
                    target.display_address()
                ),
            )
        }
    }
}

fn destination(address: &str, config: &Config) -> io::Result<Target> {
    let target = Target::resolve_server_str(address, config)?;
    if target.local_path().is_some() {
        return Err(invalid("expected a remote SSH or Tailscale destination"));
    }
    Ok(target)
}

async fn deploy(
    ssh: Ssh<'_>,
    path: PathBuf,
    enable_service: bool,
    io_timeout: Duration,
) -> io::Result<String> {
    let (file, length, architecture, digest) = tokio::task::spawn_blocking(move || {
        let mut file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(invalid("the deployment binary must be a regular file"));
        }
        let mut header = [0; 20];
        file.read_exact(&mut header)?;
        let architecture = linux_arch(&header)?;
        let length = metadata.len();
        file.rewind()?;
        let mut hasher = Sha256::new();
        if io::copy(&mut (&mut file).take(length), &mut hasher)? != length {
            return Err(invalid(
                "the deployment binary changed while calculating its checksum",
            ));
        }
        file.rewind()?;
        let digest = format!("{:x}", hasher.finalize());
        Ok::<_, io::Error>((file, length, architecture, digest))
    })
    .await??;
    let cmd = format!(
        "set -eu\nexpected_arch={architecture}\nexpected_hash={digest}\nexpected_protocol={VERSION}\n{INSTALL}"
    );
    let mut image = tokio::fs::File::from_std(file).take(length);
    ssh.run(&cmd, Some(&mut image), io_timeout).await?;
    if enable_service {
        ssh.run(
            r#"exec "$HOME/.local/bin/teatime" server install"#,
            None,
            io_timeout,
        )
        .await
        .map_err(|error| {
            io::Error::other(format!(
                "Teatime installed, but enabling the user service failed: {error}"
            ))
        })?;
    }
    Ok(digest)
}

fn linux_arch(image: &[u8]) -> io::Result<&'static str> {
    const ELF: &[u8] = b"\x7fELF\x02\x01\x01";
    if !image.starts_with(ELF) || !matches!(image.get(16..18), Some([2 | 3, 0])) {
        return Err(invalid(
            "expected an executable 64-bit little-endian Linux ELF binary; use --binary PATH",
        ));
    }
    match image.get(18..20) {
        Some([62, 0]) => Ok("x86_64"),
        Some([183, 0]) => Ok("aarch64"),
        _ => Err(invalid(
            "deployment supports Linux x86_64 and aarch64 binaries",
        )),
    }
}

pub async fn tailscale(options: &GlobalOptions, action: TailscaleCommand) -> io::Result<()> {
    reject_address_flags(options)?;
    let mut command = Command::new("tailscale");
    match action {
        TailscaleCommand::Status => {
            command.args(["status", "--json", "--peers=false"]);
            let stdout = captured(command, None, options.timeout).await?;
            let status: Value = serde_json::from_str(&stdout)?;
            let state = status["BackendState"]
                .as_str()
                .ok_or_else(|| invalid("invalid Tailscale status response"))?;
            let node = status["Self"]["DNSName"].as_str().unwrap_or_default();
            let node = safe_diagnostic(node);
            print_result(
                options,
                json!({
                    "state": state,
                    "node": node,
                    "addresses": status["TailscaleIPs"],
                    "online": status["Self"]["Online"],
                }),
                &format!("{} {}", safe_diagnostic(state), node),
            )
        }
        TailscaleCommand::Enable | TailscaleCommand::Disable => {
            let enabled = action == TailscaleCommand::Enable;
            command.args(["set", if enabled { "--ssh=true" } else { "--ssh=false" }]);
            captured(command, None, options.timeout).await?;
            let state = if enabled { "enabled" } else { "disabled" };
            print_result(
                options,
                json!({"ssh_enabled": enabled}),
                &format!("Tailscale SSH {state}"),
            )
        }
        TailscaleCommand::Auth => {
            if options.json {
                return Err(invalid("Tailscale authentication is interactive"));
            }
            let status = command.arg("login").kill_on_drop(true).status().await?;
            if !status.success() {
                return Err(io::Error::other(format!(
                    "tailscale login exited with {status}"
                )));
            }
            Ok(())
        }
    }
}

fn reject_address_flags(options: &GlobalOptions) -> io::Result<()> {
    if options.server.is_some() || options.client.is_some() {
        Err(invalid("this command does not accept -S or -C"))
    } else {
        Ok(())
    }
}

fn print_result(options: &GlobalOptions, data: Value, text: &str) -> io::Result<()> {
    if options.json {
        println!("{}", serde_json::to_string_pretty(&data)?);
    } else {
        println!("{text}");
    }
    Ok(())
}
