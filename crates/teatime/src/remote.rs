use std::{
    env,
    fs::{File, OpenOptions},
    io::{self, Read, Seek, SeekFrom},
    os::unix::fs::OpenOptionsExt as _,
    path::{Path, PathBuf},
    time::Duration,
};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use teatime_config::{lua::Layer, storage::Paths};
use teatime_protocol::{ATTACH_CAPABILITIES, Message, VERSION, invalid};
use tokio::{io::AsyncReadExt as _, process::Command, time::Instant};

use crate::{
    cli::{GlobalOptions, RemoteCommand, TailscaleCommand},
    client::{Client, Target},
    config::{Config, Remote, valid_remote_endpoint},
    transport::{Ssh, captured, safe_diagnostic},
};

const MAX_ELF_PHNUM: u16 = 1024;
const MAX_ELF_DYNAMIC_BYTES: u64 = 1024 * 1024;
const PROBE_ARCH: &str = "uname -s && uname -m";

// This command accepts only the caller's checked Linux architecture, SHA-256, and expected
// protocol number as interpolations. The program itself is transferred on stdin.
// Keep it POSIX/BusyBox-compatible (no GNU-only flags such as `mv -T`).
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
if ! description=$("$staged" --version); then
    echo 'Failed to execute uploaded Teatime executable' >&2
    exit 1
fi
case "$description" in
    "teatime "*" protocol $expected_protocol") ;;
    *) echo 'Incompatible Teatime executable' >&2; exit 1 ;;
esac
if [ -d "$dir/teatime" ]; then
    echo 'Cannot replace directory at ~/.local/bin/teatime' >&2
    exit 1
fi
mv -f -- "$staged" "$dir/teatime"
"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LinuxArch {
    X86_64,
    Aarch64,
}

impl LinuxArch {
    const fn as_str(self) -> &'static str {
        match self {
            Self::X86_64 => "x86_64",
            Self::Aarch64 => "aarch64",
        }
    }

    const fn payload_filename(self) -> &'static str {
        match self {
            Self::X86_64 => "teatime-linux-x86_64",
            Self::Aarch64 => "teatime-linux-aarch64",
        }
    }

    const fn musl_target(self) -> &'static str {
        match self {
            Self::X86_64 => "x86_64-unknown-linux-musl",
            Self::Aarch64 => "aarch64-unknown-linux-musl",
        }
    }

    fn parse_uname(os: &str, machine: &str) -> io::Result<Self> {
        if os != "Linux" {
            return Err(invalid(format!(
                "remote install only supports Linux destinations (remote reported {})",
                safe_diagnostic(os),
            )));
        }
        match machine {
            "x86_64" => Ok(Self::X86_64),
            "aarch64" => Ok(Self::Aarch64),
            other => Err(invalid(format!(
                "remote install supports Linux x86_64 and aarch64 destinations (remote reported {})",
                safe_diagnostic(other),
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ElfInfo {
    arch: LinuxArch,
    is_static: bool,
}

struct PreparedPayload {
    file: File,
    length: u64,
    elf: ElfInfo,
    digest: String,
}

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
            let deadline = Instant::now() + options.timeout;
            let (binary_path, expected_arch) = match binary {
                Some(path) => (path, None),
                None => {
                    let remote_arch = probe_remote_arch(&ssh, deadline).await?;
                    let current_exe = env::current_exe()?;
                    let current_dir = env::current_dir().ok();
                    let cargo_target_dir = env::var_os("CARGO_TARGET_DIR").map(PathBuf::from);
                    let path = tokio::task::spawn_blocking(move || {
                        resolve_static_payload(
                            remote_arch,
                            &current_exe,
                            current_dir.as_deref(),
                            cargo_target_dir.as_deref(),
                        )
                    })
                    .await??;
                    (path, Some(remote_arch))
                }
            };
            let (arch, sha256) =
                deploy(ssh, binary_path, expected_arch, enable_service, deadline).await?;
            print_result(
                options,
                json!({
                    "installed": true,
                    "server": target.display_address(),
                    "arch": arch.as_str(),
                    "sha256": sha256,
                    "service_enabled": enable_service,
                }),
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

fn remaining_timeout(deadline: Instant) -> io::Result<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|remaining| !remaining.is_zero())
        .ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "remote install timed out"))
}

async fn probe_remote_arch(ssh: &Ssh<'_>, deadline: Instant) -> io::Result<LinuxArch> {
    let output = ssh
        .run(PROBE_ARCH, None, remaining_timeout(deadline)?)
        .await?;
    parse_probe_output(&output)
}

fn parse_probe_output(stdout: &str) -> io::Result<LinuxArch> {
    let mut lines = stdout
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty());
    let os = lines
        .next()
        .ok_or_else(|| invalid("could not determine remote operating system"))?;
    let machine = lines
        .next()
        .ok_or_else(|| invalid("could not determine remote CPU architecture"))?;
    if lines.next().is_some() {
        return Err(invalid(
            "unexpected output while probing remote architecture",
        ));
    }
    LinuxArch::parse_uname(os, machine)
}

fn resolve_static_payload(
    target_arch: LinuxArch,
    current_exe: &Path,
    current_dir: Option<&Path>,
    cargo_target_dir: Option<&Path>,
) -> io::Result<PathBuf> {
    let bundled = bundled_payload_path(current_exe, target_arch);
    if let Some(ref path) = bundled
        && path.exists()
    {
        return validate_auto_payload(path, target_arch, "bundled static payload");
    }

    for checkout in checkout_payload_paths(current_exe, current_dir, cargo_target_dir, target_arch)
    {
        if checkout.exists() {
            return validate_auto_payload(&checkout, target_arch, "checkout musl build");
        }
    }

    if let Ok(elf) = inspect_elf_path(current_exe) {
        if elf.is_static && elf.arch == target_arch {
            return Ok(current_exe.to_path_buf());
        }
        if !elf.is_static && elf.arch == target_arch {
            let bundled_hint = bundled
                .as_deref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| {
                    format!("../libexec/teatime/{}", target_arch.payload_filename())
                });
            return Err(invalid(format!(
                "no static Linux {} payload found at {bundled_hint} or target/{}/release/teatime, and {} is dynamically linked; install a release package with bundled static payloads, run `make static-release`, or pass `--binary PATH`",
                target_arch.as_str(),
                target_arch.musl_target(),
                current_exe.display(),
            )));
        }
    }

    let bundled_hint = bundled
        .as_deref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| format!("../libexec/teatime/{}", target_arch.payload_filename()));
    Err(invalid(format!(
        "no static Linux {} payload found at {bundled_hint} or target/{}/release/teatime; install a release package with bundled static payloads, build one with `make static-release`, or pass `--binary PATH`",
        target_arch.as_str(),
        target_arch.musl_target(),
    )))
}

fn bundled_payload_path(current_exe: &Path, target_arch: LinuxArch) -> Option<PathBuf> {
    let prefix = current_exe.parent()?.parent()?;
    Some(
        prefix
            .join("libexec")
            .join("teatime")
            .join(target_arch.payload_filename()),
    )
}

fn checkout_payload_paths(
    current_exe: &Path,
    current_dir: Option<&Path>,
    cargo_target_dir: Option<&Path>,
    target_arch: LinuxArch,
) -> Vec<PathBuf> {
    let rel = Path::new(target_arch.musl_target())
        .join("release")
        .join("teatime");
    let mut paths = Vec::new();
    if let Some(dir) = current_dir {
        paths.push(dir.join("target").join(&rel));
    }
    if let Some(dir) = cargo_target_dir {
        let candidate = dir.join(&rel);
        if !paths.contains(&candidate) {
            paths.push(candidate);
        }
    }
    if let Some(target_root) = current_exe
        .ancestors()
        .find(|dir| dir.file_name().is_some_and(|name| name == "target"))
    {
        let candidate = target_root.join(&rel);
        if !paths.contains(&candidate) {
            paths.push(candidate);
        }
    }
    paths
}

fn validate_auto_payload(path: &Path, target_arch: LinuxArch, source: &str) -> io::Result<PathBuf> {
    let elf = inspect_elf_path(path).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("{source} at {} is invalid: {error}", path.display()),
        )
    })?;
    if elf.arch != target_arch {
        return Err(invalid(format!(
            "{source} at {} is for Linux {}, expected Linux {}",
            path.display(),
            elf.arch.as_str(),
            target_arch.as_str(),
        )));
    }
    if !elf.is_static {
        return Err(invalid(format!(
            "{source} at {} is dynamically linked; reinstall a package with static musl payloads, run `make static-release`, or pass `--binary PATH`",
            path.display(),
        )));
    }
    Ok(path.to_path_buf())
}

async fn deploy(
    ssh: Ssh<'_>,
    path: PathBuf,
    expected_arch: Option<LinuxArch>,
    enable_service: bool,
    deadline: Instant,
) -> io::Result<(LinuxArch, String)> {
    let prepared =
        tokio::task::spawn_blocking(move || prepare_payload(&path, expected_arch)).await??;
    let cmd = format!(
        "set -eu\nexpected_arch={}\nexpected_hash={}\nexpected_protocol={VERSION}\n{INSTALL}",
        prepared.elf.arch.as_str(),
        prepared.digest,
    );
    let mut image = tokio::fs::File::from_std(prepared.file).take(prepared.length);
    if let Err(error) = ssh
        .run(&cmd, Some(&mut image), remaining_timeout(deadline)?)
        .await
    {
        return Err(annotate_deploy_error(error, prepared.elf.is_static));
    }
    if enable_service {
        ssh.run(
            r#"exec "$HOME/.local/bin/teatime" server install"#,
            None,
            remaining_timeout(deadline)?,
        )
        .await
        .map_err(|error| {
            io::Error::other(format!(
                "Teatime installed, but enabling the user service failed: {error}"
            ))
        })?;
    }
    Ok((prepared.elf.arch, prepared.digest))
}

fn prepare_payload(path: &Path, expected_arch: Option<LinuxArch>) -> io::Result<PreparedPayload> {
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(invalid("the deployment binary must be a regular file"));
    }
    let length = metadata.len();
    let elf = inspect_elf(&mut file, length)?;
    if let Some(expected) = expected_arch
        && elf.arch != expected
    {
        return Err(invalid(format!(
            "selected binary {} is for Linux {}, expected Linux {}",
            path.display(),
            elf.arch.as_str(),
            expected.as_str(),
        )));
    }
    file.rewind()?;
    let mut hasher = Sha256::new();
    if io::copy(&mut (&mut file).take(length), &mut hasher)? != length {
        return Err(invalid(
            "the deployment binary changed while calculating its checksum",
        ));
    }
    file.rewind()?;
    let digest = format!("{:x}", hasher.finalize());
    Ok(PreparedPayload {
        file,
        length,
        elf,
        digest,
    })
}

fn inspect_elf_path(path: &Path) -> io::Result<ElfInfo> {
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(invalid("the deployment binary must be a regular file"));
    }
    inspect_elf(&mut file, metadata.len())
}

fn inspect_elf(file: &mut File, file_len: u64) -> io::Result<ElfInfo> {
    const ELF_MAGIC: &[u8] = b"\x7fELF\x02\x01\x01";
    const PT_DYNAMIC: u32 = 2;
    const PT_INTERP: u32 = 3;
    const DT_NULL: i64 = 0;
    const DT_NEEDED: i64 = 1;

    file.rewind()?;
    let mut header = [0u8; 64];
    file.read_exact(&mut header).map_err(|_| {
        invalid("expected an executable 64-bit little-endian Linux ELF binary; use --binary PATH")
    })?;
    if !header.starts_with(ELF_MAGIC) || !matches!(header[16..18], [2 | 3, 0]) {
        return Err(invalid(
            "expected an executable 64-bit little-endian Linux ELF binary; use --binary PATH",
        ));
    }
    let arch = match header[18..20] {
        [62, 0] => LinuxArch::X86_64,
        [183, 0] => LinuxArch::Aarch64,
        _ => {
            return Err(invalid(
                "deployment supports Linux x86_64 and aarch64 binaries",
            ));
        }
    };

    let phoff = u64::from_le_bytes(header[32..40].try_into().unwrap_or([0; 8]));
    let phentsize = u16::from_le_bytes(header[54..56].try_into().unwrap_or([0; 2]));
    let phnum = u16::from_le_bytes(header[56..58].try_into().unwrap_or([0; 2]));
    if phnum == 0 {
        return Ok(ElfInfo {
            arch,
            is_static: true,
        });
    }
    if phnum > MAX_ELF_PHNUM || phentsize < 56 {
        return Err(invalid(
            "ELF program header table is malformed or oversized",
        ));
    }
    let table_len = u64::from(phnum)
        .checked_mul(u64::from(phentsize))
        .ok_or_else(|| invalid("ELF program header table overflows"))?;
    let table_end = phoff
        .checked_add(table_len)
        .ok_or_else(|| invalid("ELF program header table overflows"))?;
    if table_end > file_len {
        return Err(invalid("ELF program header table is truncated"));
    }

    let mut has_interp = false;
    let mut dynamic_segments = Vec::new();
    let mut phdr = [0u8; 56];
    for index in 0..phnum {
        let entry_off = phoff + u64::from(index) * u64::from(phentsize);
        file.seek(SeekFrom::Start(entry_off))?;
        file.read_exact(&mut phdr)?;
        let p_type = u32::from_le_bytes(phdr[0..4].try_into().unwrap_or([0; 4]));
        if p_type == PT_INTERP {
            has_interp = true;
            break;
        }
        if p_type == PT_DYNAMIC {
            let p_offset = u64::from_le_bytes(phdr[8..16].try_into().unwrap_or([0; 8]));
            let p_filesz = u64::from_le_bytes(phdr[32..40].try_into().unwrap_or([0; 8]));
            dynamic_segments.push((p_offset, p_filesz));
        }
    }

    let mut has_needed = false;
    if !has_interp {
        for (dyn_off, dyn_size) in dynamic_segments {
            if dyn_size > MAX_ELF_DYNAMIC_BYTES
                || dyn_off
                    .checked_add(dyn_size)
                    .is_none_or(|end| end > file_len)
            {
                return Err(invalid("ELF dynamic section is truncated or oversized"));
            }
            file.seek(SeekFrom::Start(dyn_off))?;
            let entries = dyn_size / 16;
            let mut dyn_entry = [0u8; 16];
            for _ in 0..entries {
                file.read_exact(&mut dyn_entry)?;
                let d_tag = i64::from_le_bytes(dyn_entry[0..8].try_into().unwrap_or([0; 8]));
                if d_tag == DT_NULL {
                    break;
                }
                if d_tag == DT_NEEDED {
                    has_needed = true;
                    break;
                }
            }
            if has_needed {
                break;
            }
        }
    }

    Ok(ElfInfo {
        arch,
        is_static: !has_interp && !has_needed,
    })
}

fn annotate_deploy_error(error: io::Error, is_static: bool) -> io::Error {
    let message = error.to_string();
    let loader_error = message.contains("GLIBC_")
        || message.contains("error while loading shared libraries")
        || message.contains("cannot open shared object file")
        || message.contains("ld-linux")
        || (!is_static && message.contains("Failed to execute uploaded Teatime executable"));
    if loader_error {
        io::Error::new(
            error.kind(),
            format!(
                "{message}; hint: the uploaded binary requires shared libraries or a newer glibc on the remote host — omit --binary to use the bundled static payload, build one with `make static-release`, or pass a static binary via `--binary PATH`"
            ),
        )
    } else {
        error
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

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    static SERIAL: AtomicU32 = AtomicU32::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let path = env::temp_dir().join(format!(
                "tt-remote-unit-{}-{}",
                std::process::id(),
                SERIAL.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn make_elf(arch: LinuxArch, with_interp: bool, with_needed: bool) -> Vec<u8> {
        let machine: u16 = match arch {
            LinuxArch::X86_64 => 62,
            LinuxArch::Aarch64 => 183,
        };
        let mut phdrs = Vec::new();
        let mut payload = Vec::new();
        let phnum = u16::from(with_interp) + u16::from(with_needed);
        let data_off = 64u64 + u64::from(phnum) * 56;
        if with_interp {
            let interp = b"/lib64/ld-linux-x86-64.so.2\0";
            let off = data_off + payload.len() as u64;
            payload.extend_from_slice(interp);
            let mut ph = [0u8; 56];
            ph[0..4].copy_from_slice(&3u32.to_le_bytes()); // PT_INTERP
            ph[8..16].copy_from_slice(&off.to_le_bytes());
            ph[32..40].copy_from_slice(&(interp.len() as u64).to_le_bytes());
            phdrs.extend_from_slice(&ph);
        }
        if with_needed {
            let off = data_off + payload.len() as u64;
            let mut dyn_bytes = Vec::new();
            dyn_bytes.extend_from_slice(&1i64.to_le_bytes()); // DT_NEEDED
            dyn_bytes.extend_from_slice(&1u64.to_le_bytes());
            dyn_bytes.extend_from_slice(&0i64.to_le_bytes()); // DT_NULL
            dyn_bytes.extend_from_slice(&0u64.to_le_bytes());
            payload.extend_from_slice(&dyn_bytes);
            let mut ph = [0u8; 56];
            ph[0..4].copy_from_slice(&2u32.to_le_bytes()); // PT_DYNAMIC
            ph[8..16].copy_from_slice(&off.to_le_bytes());
            ph[32..40].copy_from_slice(&(dyn_bytes.len() as u64).to_le_bytes());
            phdrs.extend_from_slice(&ph);
        }
        let mut ehdr = [0u8; 64];
        ehdr[0..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
        ehdr[16..18].copy_from_slice(&3u16.to_le_bytes()); // ET_DYN
        ehdr[18..20].copy_from_slice(&machine.to_le_bytes());
        ehdr[20..24].copy_from_slice(&1u32.to_le_bytes());
        if phnum > 0 {
            ehdr[32..40].copy_from_slice(&64u64.to_le_bytes());
            ehdr[54..56].copy_from_slice(&56u16.to_le_bytes());
            ehdr[56..58].copy_from_slice(&phnum.to_le_bytes());
        }
        ehdr[52..54].copy_from_slice(&64u16.to_le_bytes());

        let mut out = Vec::with_capacity(64 + phdrs.len() + payload.len());
        out.extend_from_slice(&ehdr);
        out.extend_from_slice(&phdrs);
        out.extend_from_slice(&payload);
        out
    }

    #[test]
    fn probe_output_accepts_linux_x86_64_and_aarch64_and_rejects_others() {
        assert_eq!(
            parse_probe_output("Linux\nx86_64\n").unwrap(),
            LinuxArch::X86_64
        );
        assert_eq!(
            parse_probe_output("Linux\naarch64\n").unwrap(),
            LinuxArch::Aarch64
        );
        assert!(parse_probe_output("Darwin\narm64\n").is_err());
        assert!(parse_probe_output("FreeBSD\nx86_64\n").is_err());
        assert!(parse_probe_output("Linux\nriscv64\n").is_err());
        assert!(parse_probe_output("Linux\nx86_64\nextra\n").is_err());
        assert!(parse_probe_output("").is_err());
    }

    #[test]
    fn elf_inspection_distinguishes_static_dynamic_and_architectures() {
        let dir = TempDir::new();
        for arch in [LinuxArch::X86_64, LinuxArch::Aarch64] {
            let static_bin = dir.0.join(format!("static-{}", arch.as_str()));
            fs::write(&static_bin, make_elf(arch, false, false)).unwrap();
            assert_eq!(
                inspect_elf_path(&static_bin).unwrap(),
                ElfInfo {
                    arch,
                    is_static: true,
                }
            );

            let interp_bin = dir.0.join(format!("interp-{}", arch.as_str()));
            fs::write(&interp_bin, make_elf(arch, true, false)).unwrap();
            assert_eq!(
                inspect_elf_path(&interp_bin).unwrap(),
                ElfInfo {
                    arch,
                    is_static: false,
                }
            );

            let needed_bin = dir.0.join(format!("needed-{}", arch.as_str()));
            fs::write(&needed_bin, make_elf(arch, false, true)).unwrap();
            assert_eq!(
                inspect_elf_path(&needed_bin).unwrap(),
                ElfInfo {
                    arch,
                    is_static: false,
                }
            );
        }

        let not_elf = dir.0.join("not-elf");
        fs::write(&not_elf, b"#!/bin/sh\necho hi\n").unwrap();
        assert!(inspect_elf_path(&not_elf).is_err());
    }

    #[test]
    fn resolve_static_payload_covers_all_four_arch_pairs_and_fallback_order() {
        let dir = TempDir::new();
        for desktop_arch in [LinuxArch::X86_64, LinuxArch::Aarch64] {
            let prefix = dir.0.join(format!("prefix-{}", desktop_arch.as_str()));
            let bin_dir = prefix.join("bin");
            let libexec = prefix.join("libexec/teatime");
            fs::create_dir_all(&bin_dir).unwrap();
            fs::create_dir_all(&libexec).unwrap();

            let exe = bin_dir.join("teatime");
            fs::write(&exe, make_elf(desktop_arch, true, true)).unwrap();
            let x64_payload = libexec.join("teatime-linux-x86_64");
            let arm_payload = libexec.join("teatime-linux-aarch64");
            fs::write(&x64_payload, make_elf(LinuxArch::X86_64, false, false)).unwrap();
            fs::write(&arm_payload, make_elf(LinuxArch::Aarch64, false, false)).unwrap();

            for server_arch in [LinuxArch::X86_64, LinuxArch::Aarch64] {
                let selected = resolve_static_payload(server_arch, &exe, None, None).unwrap();
                let expected = match server_arch {
                    LinuxArch::X86_64 => &x64_payload,
                    LinuxArch::Aarch64 => &arm_payload,
                };
                assert_eq!(&selected, expected);
            }
        }

        // Checkout musl build fallback when bundled payload is absent.
        let checkout = dir.0.join("checkout");
        let exe = checkout.join("bin/teatime");
        fs::create_dir_all(exe.parent().unwrap()).unwrap();
        fs::write(&exe, make_elf(LinuxArch::X86_64, true, true)).unwrap();
        let musl = checkout.join("target/aarch64-unknown-linux-musl/release/teatime");
        fs::create_dir_all(musl.parent().unwrap()).unwrap();
        fs::write(&musl, make_elf(LinuxArch::Aarch64, false, false)).unwrap();
        assert_eq!(
            resolve_static_payload(LinuxArch::Aarch64, &exe, Some(&checkout), None).unwrap(),
            musl
        );

        // Fallback to current_exe only when it is static and matches destination arch.
        let static_exe = dir.0.join("standalone/bin/teatime");
        fs::create_dir_all(static_exe.parent().unwrap()).unwrap();
        fs::write(&static_exe, make_elf(LinuxArch::X86_64, false, false)).unwrap();
        assert_eq!(
            resolve_static_payload(LinuxArch::X86_64, &static_exe, None, None).unwrap(),
            static_exe
        );
        assert!(resolve_static_payload(LinuxArch::Aarch64, &static_exe, None, None).is_err());

        // Dynamic current_exe with no bundled/checkout payload fails clearly with hint.
        let dyn_exe = dir.0.join("dynamic/bin/teatime");
        fs::create_dir_all(dyn_exe.parent().unwrap()).unwrap();
        fs::write(&dyn_exe, make_elf(LinuxArch::X86_64, true, true)).unwrap();
        let err = resolve_static_payload(LinuxArch::X86_64, &dyn_exe, None, None).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("dynamically linked"), "{msg}");
        assert!(msg.contains("make static-release"), "{msg}");
        assert!(msg.contains("--binary PATH"), "{msg}");

        // Wrong-architecture bundled payload is rejected before upload.
        let bad_prefix = dir.0.join("bad-prefix");
        let bad_exe = bad_prefix.join("bin/teatime");
        let bad_payload = bad_prefix.join("libexec/teatime/teatime-linux-aarch64");
        fs::create_dir_all(bad_exe.parent().unwrap()).unwrap();
        fs::create_dir_all(bad_payload.parent().unwrap()).unwrap();
        fs::write(&bad_exe, make_elf(LinuxArch::X86_64, true, true)).unwrap();
        fs::write(&bad_payload, make_elf(LinuxArch::X86_64, false, false)).unwrap();
        let err = resolve_static_payload(LinuxArch::Aarch64, &bad_exe, None, None).unwrap_err();
        assert!(err.to_string().contains("expected Linux aarch64"), "{err}");
    }

    #[test]
    fn annotate_deploy_error_adds_hint_for_glibc_and_dynamic_failures() {
        let glibc = annotate_deploy_error(
            io::Error::other("libc.so.6: version `GLIBC_2.39' not found"),
            false,
        );
        assert!(glibc.to_string().contains("make static-release"));
        assert!(glibc.to_string().contains("--binary PATH"));

        let alpine_dyn = annotate_deploy_error(
            io::Error::other("Failed to execute uploaded Teatime executable"),
            false,
        );
        assert!(alpine_dyn.to_string().contains("bundled static payload"));

        let checksum =
            annotate_deploy_error(io::Error::other("Teatime upload checksum mismatch"), false);
        assert!(!checksum.to_string().contains("make static-release"));
    }
}
