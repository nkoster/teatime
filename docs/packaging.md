# Building release packages

Run `make package` on a supported build host. It builds both release
executables with the locked dependency graph and writes host-specific
artifacts to `target/packages`. For an existing release build, use
`sh packaging/package.sh PATH_TO_RELEASE_DIR OUTPUT_DIR`. The package
script expects a GUI-enabled build of `teatime` alongside `teatimed`.

| Build host | Artifacts |
| --- | --- |
| Linux x86_64 or aarch64 | Tarball and Debian package with both binaries, desktop entry and icon |
| macOS Intel or Apple Silicon | ZIP containing an ad-hoc-signed `Teatime.app` with both executables |
| FreeBSD amd64 or aarch64 | Binary tarball with desktop files, source distfile, and ports collection metadata |

The Linux Debian package targets distributions with glibc 2.39 or newer and
the listed X11 and Wayland runtime libraries. Build it on Ubuntu 24.04 to
use the CI baseline. Install it with `apt install ./teatime_VERSION_ARCH.deb`.
The tarball layout can be copied into a user or system prefix. The macOS
bundle is architecture-specific and uses ad-hoc signing. Public macOS
distribution can use an Apple Developer ID and notarization separately.

The FreeBSD port archive contains `Makefile`, `pkg-descr`, `pkg-plist`,
and a crate list generated from the same `Cargo.lock` as the source distfile.
To build a local port, extract the port archive into a ports tree as
`sysutils/teatime`, place the corresponding source distfile in `DISTDIR`,
then run `make makesum` followed by `make package` in the port directory.
The port fetches crates using the ports infrastructure. FreeBSD uses the
standard daemon autostart and manual `server start` paths. Automatic login
service installation is available through systemd on Linux and LaunchAgents
on macOS.

The [platform workflow](../.github/workflows/platforms.yml) builds and tests
each architecture and uploads the resulting archives as CI artifacts.
