# Packages and maintenance

## Support matrix

Teatime is in pre-release. Linux x86_64 is the local test platform.
Check the [platform run](https://github.com/nkoster/teatime/actions/workflows/platforms.yml)
for the commit and architecture you plan to use.

| Target | Coverage | Verification |
| --- | --- | --- |
| Linux x86_64 (amd64) and aarch64 (arm64) | Ubuntu 22.04 native CI targets, desktop and headless builds | [Platform validation](../.github/workflows/platforms.yml) runs [workspace tests](../.github/workflows/verify.sh), an [offline tarball install](../packaging/linux/test_installer.py) and [Debian metadata and binary checks](../packaging/linux/candidate.py). |
| Local sessions and desktop | PTY lifecycle in CI. Graphical behavior depends on the display environment. | [Shell I/O, resize, detach and reconnect](../crates/teatimed/tests/headless.rs). Check [X11 and Wayland separately](desktop.md#desktop-acceptance-criteria) on the target system. |
| OpenSSH | Proxy and reconnect tests use a local SSH stand-in. | [Snapshot after proxy loss](../crates/teatime/tests/restore.rs). [Test the destination](remote.md#test-and-attach) before use. |
| Tailscale SSH | Experimental. Live tailnet verification is pending. | [Simulated routing and policy refusal](../crates/teatime/tests/commands.rs). Repeat the [setup](remote.md#tailscale-ssh) on two authorized nodes. |
| macOS and FreeBSD | Unsupported. No native CI or validated distribution. | [Packaging scripts](../packaging/package.sh) only. |

## Build packages

Run `make package` on the build host. It builds the desktop release
executables with the locked dependency graph, builds the native static
headless musl target on Linux (`$(uname -m)-unknown-linux-musl`, requiring
`musl-tools` and `rustup target add "$(uname -m)-unknown-linux-musl"`), and
writes host-specific artifacts to `target/packages`. For an existing release
build, use `sh packaging/package.sh PATH_TO_RELEASE_DIR OUTPUT_DIR`. The
package script expects a GUI-enabled build of `teatime` alongside `teatimed`.

| Build host | Artifacts |
| --- | --- |
| Linux x86_64 or aarch64 | Desktop tarball + `.sha256`, Debian package (both containing native `bin/teatime` and `bin/teatimed`, desktop entry, icons and bundled static remote payloads under `libexec/teatime/`), and standalone static headless tarball `teatime-VERSION-linux-ARCH-musl.tar.gz` + `.sha256` |
| macOS Intel or Apple Silicon | ZIP containing an ad-hoc-signed `Teatime.app` with both executables |
| FreeBSD amd64 or aarch64 | Binary tarball with desktop files, source distfile, and ports collection metadata |

Linux CI packages are assembled in two stages: parallel native builders on
Ubuntu 22.04 (`x86_64` and `aarch64`) build and verify their desktop and
static musl binaries, then downstream packaging runners collect both musl
binaries and bundle both `libexec/teatime/teatime-linux-x86_64` and
`libexec/teatime/teatime-linux-aarch64` into every desktop tarball and `.deb`
(`TEATIME_REQUIRE_ALL_MUSL=1`). Local `make package` and `make release` runs
include the native musl binary and include the other architecture when already
built under `target/<arch>-unknown-linux-musl/release/teatime` or supplied via
`TEATIME_MUSL_X86_64` / `TEATIME_MUSL_AARCH64` (or `*_DIR`), without requiring
a cross-C toolchain for vendored Lua 5.4 on developer hosts. See
[ADR 0043](adr/0043-portable-remote-deployment.md).

The desktop binaries target glibc 2.35 or
newer with the required X11 and Wayland runtime libraries. Linux packaging
uses `readelf` from `binutils` to read the requirements of both desktop
binaries and to verify that every static musl binary matches its expected ELF
architecture with zero `PT_INTERP` or `NEEDED` entries.
The Debian package declares glibc 2.35 as its minimum and raises it if the
binaries require a newer version. Install it with
`sudo apt install ./teatime_VERSION_ARCH.deb`. The tarball layout can be copied
into a user or system prefix.

### Unverified macOS and FreeBSD builds

The macOS bundle is architecture-specific and
uses ad-hoc signing. Public macOS distribution can use an Apple Developer
ID and notarization separately.

The FreeBSD port archive contains `Makefile`, `pkg-descr`, `pkg-plist`,
and a crate list generated from the same `Cargo.lock` as the source distfile.
To build a local port, extract the port archive into a ports tree as
`sysutils/teatime`, place the corresponding source distfile in `DISTDIR`,
then run `make makesum` followed by `make package` in the port directory.
The port fetches crates using the ports infrastructure. FreeBSD uses the
standard daemon autostart and manual `server start` paths. Automatic login
service installation is available through systemd on Linux and LaunchAgents
on macOS.

## Linux installer

The [installer](../www/install.sh) uses GitHub's latest stable release by
default. It requests `teatime-linux-ARCH.tar.gz` and its `.sha256` file
(or `teatime-linux-ARCH-musl.tar.gz` and its `.sha256` file with `--headless`).
An explicit tag selects `teatime-VERSION-linux-ARCH.tar.gz` (or
`teatime-VERSION-linux-ARCH-musl.tar.gz` with `--headless`) and its checksum.
A failed download or verification stops installation without switching channels.
For versions through v0.1.5, use the [direct tarball or Debian package](https://github.com/nkoster/teatime/releases).
Those releases lack the checksum file and daemon version command.

```sh
sh www/install.sh --dry-run
sh www/install.sh
sh www/install.sh --headless
sh www/install.sh --version "$TAG" --prefix "$HOME/.local" --no-desktop
```

Set `TAG` to an exact release tag before using the last command. A pre-release
requires an explicit tag via `--version` or `TEATIME_VERSION`. The script needs
curl or wget, tar, GNU coreutils and flock. It installs programs under
`~/.local/bin` by default and installs bundled static remote payloads under
`~/.local/libexec/teatime/` when present in the desktop archive. `--headless`
installs the standalone static musl `teatime` and `teatimed` binaries without
desktop assets. Desktop files follow `XDG_DATA_HOME`, which defaults
to `~/.local/share` independently of the prefix. The dry run prints the URLs
and prefix without checking availability.

The installer checks the archive digest before extraction, then runs
`--version` on both staged programs (and on the native bundled payload in
`libexec/teatime/` when present). All checked executables must report the
release version and agree on the protocol. On replacement errors it restores
previous files (including bundled `libexec/teatime/` payloads) and removes
newly installed files. If restoration itself fails, keep the
backup at the reported path for manual recovery. A running daemon keeps its
existing sessions and executable until it exits. Stopping it ends those sessions.

Run `python3 packaging/linux/test_installer.py` for offline regression tests.
Set `TEATIME_TEST_PACKAGE` and `TEATIME_TEST_MUSL_PACKAGE` to freshly built
versioned desktop and standalone musl tarballs to include real package
installs. See [ADR 0020](adr/0020-linux-installer.md) for limits on rollback.

## Upgrade and rollback

**Attachment compatibility changed after v0.1.14.** The client and
running daemon must both support `RESUME_PANE` for local and remote
attachments. Both versions can report protocol v1. A successful `list`
or `server status` alone does not establish attachment compatibility.
Keep the previous client available to finish work on an older daemon.
For remote destinations, `teatime remote test HOST` checks the capability.

### Before changing files

Use a terminal outside the daemon you plan to update. Record the paths and
versions of the installed programs. Keep the previous archive or `.deb`
and its checksum if available. For a local build, save both executables,
the launcher and the icon.

```sh
command -v teatime
command -v teatimed
teatime --version
teatime config paths
teatime server status
```

Also run `teatimed --version` if available (after v0.1.5). These versions
describe files on disk. A running daemon reports its PID, socket, protocol
and session count through `server status`. Set `SOCKET` to the absolute
local socket path you intend to manage. Check each socket separately.

```sh
teatime --socket "$SOCKET" server status &&
  teatime --socket "$SOCKET" --no-autostart list
```

If stopped, skip the list and restart steps. If running, record session
names and PIDs. Inspect each session with
`teatime --socket "$SOCKET" --no-autostart session layout NAME` to include
inactive panes. Save work, close desktop windows so the layout is current,
and copy the configuration directory (including `config.json` and
`init.lua` if present) and the state directory's `desktop*.json` files
to a private backup. Use the locations from `config paths`.
**These files cannot restore processes or scrollback after daemon exit.**

### Replace the package and plan the restart

1. Use the same installation method and prefix. For a user install, run
   the [installer](#linux-installer) or unpack the tarball separately and
   rename staged files into place on the same filesystem. For Debian use
   `sudo apt install ./teatime_VERSION_ARCH.deb` with the downloaded filename.
2. Repeat the version, status and list checks. Replacing files leaves the
   existing daemon running its old code. Check for the same daemon and shell
   PIDs. If negotiation fails, use the saved client to finish your work.
3. **Stopping the daemon ends every remaining session on that socket.**
   Arrange downtime with all users and check the list again. When ready,
   choose the method that started the daemon.
   - For a background daemon, run `teatime --socket "$SOCKET" server stop`
     followed by `teatime --socket "$SOCKET" server start`.
   - For systemd, confirm the executable and socket with
     `systemctl --user cat teatime.service` and use
     `systemctl --user restart teatime.service`.
   - For a foreground daemon, run `teatime --socket "$SOCKET" server stop`
     and relaunch the original command.
4. Verify the new PID, socket and protocol with `server status` and check
   the empty session list before reopening the desktop. Run
   `teatime config validate` and try a fresh shell.

### Return to the previous package

Close desktop clients and keep a separate copy of the newer settings.
Restore the previous pair of programs and matching desktop files using
the saved archive and the same staged replacement procedure, or install
the saved `.deb` with `sudo apt install ./teatime_OLDVERSION_ARCH.deb`
and review the proposed downgrade. If settings changed, move the changed
files aside and restore the saved configuration and layouts before launch.
Repeat the checks above. If the original daemon is still running, leave it
in place. If the newer daemon has started, plan the same downtime to
switch back. Sessions lost during a restart stay lost.

### Mixed versions tested

On 2026-12-20 on Linux x86_64, the local v0.1.5 tarball and build
`be4c9f7` both reported client version 0.1.5 and protocol 1. In a private
directory, we started each foreground daemon in turn, created a shell,
replaced the installed files and ran the other client. In both directions
`server status`, `list`, `attach`, `echo $$` and **Ctrl-]** confirmed the
original daemon and shell PIDs. An explicit stop removed the socket and
ended the shell. The restored v0.1.5 pair also passed with a fresh shell.
This covers local TTY use for those two builds. Repeat the check for
each candidate and test package installation on clean target hosts.

## Publishing

### Build a candidate

Update the numeric workspace version, both Cargo lockfiles, website and
installer. Add a dated changelog entry and prepare matching release notes
with a comparison link. Run the [project checks](../PROJECT.md#testing-and-quality-assurance)
and [build the host packages](#build-packages). Verify both binary versions
and the download filenames before committing the release files.
For a candidate, stop at the release commit.
Keep any locally prepared tag private. In GitHub Actions, select
[Platform validation](../.github/workflows/platforms.yml), choose **Run
workflow** on the reviewed branch and check the full commit ID in the run.
The workflow has read-only repository permissions. A tag push cannot publish
a release.

Only a manual run assembles a candidate. It requires the following checks on
the same commit.

- Linux x86_64 and aarch64 each pass the native build/test stage
  ([verify.sh](../.github/workflows/verify.sh) `build`) with the locked
  workspace, default, glibc headless and static musl configurations, followed
  by the downstream packaging stage (`verify.sh package`) which verifies both
  native artifacts, bundles both static musl payloads into each desktop tarball
  and `.deb`, builds standalone musl archives, runs installer and candidate
  tests, and verifies hashes, static linkage and versions with
  `candidate.py record`.
- [Fuzz smoke](../.github/workflows/fuzz-smoke.yml) passes for frames and terminal.
- [Dependency audit](../.github/workflows/dependency-audit.yml) passes for
  both the main and fuzz workspaces.

Download the single `candidate-<commit>-<run ID>-<attempt>` artifact from that
run and extract it into a fresh `candidate/` directory. Keep this bundle and
the logs together before CI retention expires. Its `manifest.json` records the
run, commit, release and protocol versions, check results, standalone and
cross-architecture bundled musl hashes, and SHA-256 digests of all ten
versioned files (for each architecture: desktop tarball, desktop `.sha256`,
`.deb`, standalone musl tarball and musl `.sha256`).

### Review and decide

1. Compare `sha256sum candidate/manifest.json` with the run summary. Check
   the commit, versions and results against the selected run and compare
   `sha256sum candidate/teatime*` with the ten hashes in the manifest.
2. Test the downloaded packages on both target architectures. Record the
   agreed support scope, manual test results, accepted limitations and
   release notes alongside the run link and manifest digest.
3. Record the maintainer's and reviewer's explicit approval of that commit,
   version and manifest digest together. Without both approvals, stop here.
   A changed commit, a rebuild or lost packages require a fresh review.

### Publish the approved files

After joint approval, the maintainer creates or verifies the annotated
`v<major>.<minor>.<patch>` tag on the approved commit using the reviewed
notes. Share that tag and verify that the remote tag object matches the
local one. Set `TAG` to the tag name and `APPROVED_SHA256` to the manifest
digest **from the decision record**. From the trusted checkout, stage the
files into a new directory and create a draft in the intended repository.

```sh
python3 packaging/linux/candidate.py stage candidate dist "$TAG" "$APPROVED_SHA256" &&
  gh release create "$TAG" --draft --verify-tag --title "Teatime $TAG" --notes-from-tag dist/*
```

Staging checks the local annotated tag, its commit, the approved manifest
and the package hashes without executing any downloaded binary. It copies only
the ten versioned files and the eight stable installer aliases (desktop and
`-musl` tarballs and checksums for `x86_64` and `aarch64`). Each checksum alias
retains its versioned filename.
Inspect the draft, tag, notes and eighteen assets. The maintainer publishes the
draft as the stable release after this final check. No rebuild is involved.

Run `python3 -B packaging/linux/test_candidate.py` for the offline rehearsal
with fixture packages and disposable Git repositories. See
[ADR 0021](adr/0021-linux-release-candidates.md) for the trust boundary.
