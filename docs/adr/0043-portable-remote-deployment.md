# ADR 0043 — Portable remote deployment with bundled static musl payloads

## Context

`teatime remote install` previously defaulted to uploading `env::current_exe()`.
On a Linux desktop host, that executable dynamically links the local glibc
version and graphical libraries (`libfontconfig`, `libfreetype`,
`libharfbuzz`). Deploying it to an older glibc host (for example an older
Debian release) or a minimal musl distribution (such as Alpine Linux) failed
during the remote `--version` verification step. Requiring operators to build
or download a separate binary manually or install a cross-compilation C
toolchain for vendored Lua 5.4 added friction for routine remote setup.

## Decision

Keep the remote runtime model unchanged: a single `~/.local/bin/teatime`
executable on the destination serves `teatime proxy`, daemon autostart,
`teatime server` service management and the full CLI.

1. **Native static musl builds in CI.** Both Linux runners (`linux-x86_64` and
   `linux-aarch64`) install `musl-tools` and `<arch>-unknown-linux-musl`,
   retain the existing glibc headless tests and build, and build the locked
   workspace with `--release --no-default-features --target
   <arch>-unknown-linux-musl`. `verify.sh` checks each musl binary with
   `readelf` for the expected ELF `Machine` (`Advanced Micro Devices X86-64` or
   `AArch64`), zero `PT_INTERP` segments and zero `NEEDED` dynamic entries, and
   confirms `--version` matches the desktop release and protocol versions.
2. **Two-stage Linux CI and cross-architecture bundling.** Stage 1 (`native`)
   builds, tests and verifies each architecture's desktop and musl binaries and
   records their SHA-256 digests, commit, workflow run ID and attempt via
   `candidate.py record-native`. Stage 2 (`package`, `needs: [native]`)
   downloads both native artifacts on each runner, verifies commit, run,
   version, protocol, hashes, static ELF linkage and native `--version` via
   `candidate.py verify-native`, and runs `packaging/package.sh` with
   `TEATIME_REQUIRE_ALL_MUSL=1`. Every CI Linux desktop tarball and `.deb`
   bundles both `libexec/teatime/teatime-linux-x86_64` and
   `libexec/teatime/teatime-linux-aarch64` beside `bin/teatime`. Local
   `make release` and `make package` runs build and install the native musl
   binary and include the other architecture when already built or supplied via
   `TEATIME_MUSL_*`, without requiring a cross-C toolchain on developer hosts.
3. **Standalone musl archives and installer support.** Linux packaging also
   produces `teatime-<version>-linux-<arch>-musl.tar.gz` and its `.sha256`
   sidecar containing static `bin/teatime` and `bin/teatimed`. `candidate.py
   record` and `assemble` verify that every desktop tarball and `.deb` contains
   both static payloads with hashes identical to the respective standalone musl
   builds, keeping `candidate.py stage` strictly copy-only over
   manifest-verified hashes ([ADR 0021](0021-linux-release-candidates.md)) and
   emitting stable `teatime-linux-<arch>-musl.tar.gz` aliases alongside the
   desktop aliases. `www/install.sh` stages and rolls back both bundled
   `libexec/teatime/` payloads on desktop installs and adds `--headless` to
   install the standalone musl archive directly on servers.
4. **Automatic SSH payload selection and POSIX replacement.** When `--binary`
   is omitted, `teatime remote install` runs `uname -s && uname -m` over SSH,
   accepts only Linux `x86_64` or `aarch64`, and resolves in order:
   1. `--binary PATH` (skips the pre-upload probe for a single SSH round-trip),
   2. `../libexec/teatime/teatime-linux-<arch>` relative to `current_exe()`,
   3. `target/<arch>-unknown-linux-musl/release/teatime` in the local checkout,
   4. `current_exe()` only if it is statically linked and matches the target.

   The client parses the ELF64 header, program headers and dynamic section in
   bounded safe Rust before uploading only the matching binary, enforces a
   shared `--timeout` deadline across probe and upload steps, uses a
   POSIX/BusyBox-compatible replacement sequence (`[ -d "$dir/teatime" ]`
   followed by `mv -f -- "$staged" "$dir/teatime"`) instead of GNU `mv -fT`,
   and annotates dynamic-binary or remote loader failures with a hint pointing
   to bundled static payloads, `make static-release` or `--binary PATH`.

## Alternatives and trade-offs

- **Cross-compiling both musl targets on one runner** avoids a second CI stage
  but requires configuring cross-C toolchains for vendored Lua 5.4 and cannot
  execute the foreign binary natively for `--version` checks. Native builders
  with a downstream packaging stage keep verification native on both
  architectures.
- **Downloading payloads on demand during `teatime remote install`** would keep
  desktop packages smaller but introduces a runtime network dependency, breaks
  offline/air-gapped deployments and weakens provenance relative to the
  reviewed candidate bundle.
- **Trade-offs:** Bundling both static musl payloads increases each Linux
  desktop package size by two headless binaries and adds a short downstream
  packaging stage in CI. Explicit `--binary PATH` overrides remain supported
  for custom or local builds.
