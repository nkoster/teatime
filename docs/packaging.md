# Building release packages

Run `make package` on a supported build host. It builds both release
executables with the locked dependency graph and writes host-specific
artifacts to `target/packages`. For an existing release build, use
`sh packaging/package.sh PATH_TO_RELEASE_DIR OUTPUT_DIR`. The package
script expects a GUI-enabled build of `teatime` alongside `teatimed`.

| Build host | Artifacts |
| --- | --- |
| Linux x86_64 or aarch64 | Tarball with a separate SHA-256 file and a Debian package. Both packages contain both binaries, desktop entry and icon |
| macOS Intel or Apple Silicon | ZIP containing an ad-hoc-signed `Teatime.app` with both executables |
| FreeBSD amd64 or aarch64 | Binary tarball with desktop files, source distfile, and ports collection metadata |

The Linux CI packages are built on Ubuntu 22.04 and target glibc 2.35 or
newer with the required X11 and Wayland runtime libraries. Linux packaging
uses `readelf` from `binutils` to read the requirements of both binaries.
The Debian package declares glibc 2.35 as its minimum and raises it if the
binaries require a newer version. Install it with
`apt install ./teatime_VERSION_ARCH.deb`. The tarball layout can be copied
into a user or system prefix. The macOS bundle is architecture-specific and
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
default. A missing download or checksum stops the installation. For published
versions through v0.1.5, use the direct tarball or Debian package. Those
releases lack the checksum file and daemon version command.

```sh
sh www/install.sh --dry-run
sh www/install.sh
sh www/install.sh --version "$TAG" --prefix "$HOME/.local" --no-desktop
```

Set `TAG` to an exact release tag before using the third command. A pre-release
requires an explicit tag via `--version` or `TEATIME_VERSION`. The script needs
curl or wget, tar, GNU coreutils and flock. It installs programs under
`~/.local/bin` by default. Desktop files follow `XDG_DATA_HOME`, which defaults
to `~/.local/share` independently of the prefix.

The installer checks the archive digest before extraction, then runs
`--version` on both staged programs. Both must report the release version
and agree on the protocol. On replacement errors it restores previous files
and removes newly installed files. If restoration itself fails, keep the
backup at the reported path for manual recovery. A running daemon keeps its
existing sessions and executable until it exits. Stopping it ends those sessions.

Run `python3 packaging/linux/test_installer.py` for offline regression tests.
Set `TEATIME_TEST_PACKAGE` to the path of a freshly built versioned tarball to
include a real package install. See [ADR 0020](adr/0020-linux-installer.md)
for limits on rollback.

## Publishing

The [platform workflow](../.github/workflows/platforms.yml) builds and tests
Linux on x86_64 and aarch64 and uploads the packages as CI artifacts. Pushing a
new annotated `v<major>.<minor>.<patch>` tag publishes those packages to GitHub
Releases after both builds pass. The release uses the tag annotation as its
notes and includes unversioned tarball and checksum aliases for the installer.
See the release preparation instructions in [AGENTS.md](../AGENTS.md).
