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

### Build a candidate

Prepare the intended numeric version, changelog, website and notes as described
in [AGENTS.md](../AGENTS.md). For a candidate, stop at the release commit.
Keep any locally prepared tag private. In GitHub Actions, select
[Platform validation](../.github/workflows/platforms.yml), choose **Run
workflow** on the reviewed branch and check the full commit ID in the run.
The workflow has read-only repository permissions. A tag push cannot publish
a release.

Only a manual run assembles a candidate. It requires the following checks on
the same commit.

- Linux x86_64 and aarch64 each pass [verify.sh](../.github/workflows/verify.sh)
  with the locked workspace, default and headless configurations, packaging
  and installer tests. Each runner checks Debian metadata, compares both
  binaries with the tarball and checks the client and daemon versions.
- [Fuzz smoke](../.github/workflows/fuzz-smoke.yml) passes for frames and terminal.
- [Dependency audit](../.github/workflows/dependency-audit.yml) passes for
  both the main and fuzz workspaces.

Download the single `candidate-<commit>-<run ID>-<attempt>` artifact from that
run and extract it into a fresh `candidate/` directory. Keep this bundle and
the logs together before CI retention expires. Its `manifest.json` records the
run, commit, release and protocol versions, check results and SHA-256 digests
of both tarballs, their checksum files and both Debian packages.

### Review and decide

1. Compare `sha256sum candidate/manifest.json` with the run summary. Check
   the commit, versions and results against the selected run and compare
   `sha256sum candidate/teatime*` with the six hashes in the manifest.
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
and the package hashes. It copies only the six versioned files and the four
stable installer aliases. Each checksum alias retains the versioned filename.
Inspect the draft, tag, notes and ten assets. The maintainer publishes the
draft as the stable release after this final check. No rebuild is involved.

Run `python3 -B packaging/linux/test_candidate.py` for the offline rehearsal
with fixture packages and disposable Git repositories. See
[ADR 0021](adr/0021-linux-release-candidates.md) for the trust boundary.
