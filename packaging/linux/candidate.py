"""Record native Linux builds, assemble a candidate and stage approved assets offline."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import tarfile
import tempfile

ARCHES = {"x86_64": "amd64", "aarch64": "arm64"}
ELF_MACHINES = {"x86_64": "Advanced Micro Devices X86-64", "aarch64": "AArch64"}
NATIVE_FILES = ("desktop/teatime", "desktop/teatimed", "musl/teatime", "musl/teatimed")
VERSION = r"[0-9]+\.[0-9]+\.[0-9]+"
PASSED = {"native": "success", "package": "success", "fuzz": "success", "audit": "success"}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def output(*args, env=None):
    return subprocess.check_output(args, text=True, env=env).strip()


def stream_digest(stream):
    sha = hashlib.sha256()
    for chunk in iter(lambda: stream.read(1024 * 1024), b""):
        sha.update(chunk)
    return sha.hexdigest()


def digest(path):
    require(path.is_file() and not path.is_symlink() and path.stat().st_size,
            f"Missing or invalid file: {path}")
    with path.open("rb") as stream:
        return stream_digest(stream)


def write_json(path, data):
    path.write_text(json.dumps(data, indent=2, sort_keys=True) + "\n")


def workspace_version():
    metadata = output("cargo", "metadata", "--locked", "--no-deps", "--format-version", "1")
    packages = json.loads(metadata)["packages"]
    (version,) = [pkg["version"] for pkg in packages if pkg["name"] == "teatime"]
    require(re.fullmatch(VERSION, version), "Invalid release version")
    return version


def verify_static_elf(path, arch):
    require(arch in ELF_MACHINES, f"Unsupported architecture: {arch}")
    require(path.is_file() and not path.is_symlink() and path.stat().st_size,
            f"Missing or invalid binary: {path}")
    env = {**os.environ, "LC_ALL": "C"}
    header = output("readelf", "--wide", "-h", str(path), env=env)
    machine = None
    for line in header.splitlines():
        if line.lstrip().startswith("Machine:"):
            machine = line.split(":", 1)[1].strip()
            break
    require(machine == ELF_MACHINES[arch],
            f"Unexpected ELF machine for {path}: got {machine!r}, expected {ELF_MACHINES[arch]!r}")
    segments = output("readelf", "--wide", "-l", str(path), env=env)
    for line in segments.splitlines():
        fields = line.split()
        require(not (fields and fields[0] == "INTERP"),
                f"Static binary must not have PT_INTERP: {path}")
    dynamic = output("readelf", "--wide", "-d", str(path), env=env)
    for line in dynamic.splitlines():
        fields = line.split()
        require(not (len(fields) >= 2 and fields[1] == "(NEEDED)"),
                f"Static binary must not have NEEDED entries: {path}")


def verify_versions(client_path, daemon_path, version, expected_protocol=None):
    client = output(str(client_path), "--version")
    match = re.fullmatch(rf"teatime {re.escape(version)} protocol ([0-9]+)", client)
    require(match, f"Unexpected client version: {client}")
    protocol = match[1]
    if expected_protocol is not None:
        require(protocol == expected_protocol,
                f"Protocol mismatch: got {protocol}, expected {expected_protocol}")
    daemon = output(str(daemon_path), "--version")
    require(daemon == f"teatimed {version} protocol {protocol}",
            f"Unexpected daemon version: {daemon}")
    return protocol


def names(arch, version):
    require(re.fullmatch(VERSION, version), "Invalid release version")
    archive = f"teatime-{version}-linux-{arch}.tar.gz"
    musl_archive = f"teatime-{version}-linux-{arch}-musl.tar.gz"
    return (
        archive,
        archive + ".sha256",
        f"teatime_{version}_{ARCHES[arch]}.deb",
        musl_archive,
        musl_archive + ".sha256",
    )


def checksums(directory, arch, version):
    archive, sidecar, deb, musl_archive, musl_sidecar = names(arch, version)
    all_names = (archive, sidecar, deb, musl_archive, musl_sidecar)
    hashes = {name: digest(directory / name) for name in all_names}
    for tar_name, sha_name in ((archive, sidecar), (musl_archive, musl_sidecar)):
        expected = f"{hashes[tar_name]}  {tar_name}\n".encode()
        require((directory / sha_name).read_bytes() == expected, f"Bad checksum file: {sha_name}")
    return hashes


def record_native(desktop_dir, musl_dir, destination, run_id="", run_attempt=""):
    """Run on the native builder to capture verified desktop and musl binaries."""
    version = workspace_version()
    arch = platform.machine()
    require(arch in ARCHES, f"Unsupported architecture: {arch}")
    sources = {
        "desktop/teatime": desktop_dir / "teatime",
        "desktop/teatimed": desktop_dir / "teatimed",
        "musl/teatime": musl_dir / "teatime",
        "musl/teatimed": musl_dir / "teatimed",
    }
    for rel in ("musl/teatime", "musl/teatimed"):
        verify_static_elf(sources[rel], arch)
    protocol = verify_versions(sources["desktop/teatime"], sources["desktop/teatimed"], version)
    verify_versions(sources["musl/teatime"], sources["musl/teatimed"], version, protocol)

    if destination.exists():
        shutil.rmtree(destination)
    hashes = {}
    for rel, src in sources.items():
        dest = destination / rel
        dest.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(src, dest)
        dest.chmod(0o755)
        hashes[rel] = digest(dest)

    write_json(destination / "native.json", {
        "arch": arch,
        "commit": output("git", "rev-parse", "HEAD"),
        "protocol": protocol,
        "run_attempt": run_attempt,
        "run_id": run_id,
        "sha256": hashes,
        "version": version,
    })


def verify_native(artifacts, arch="", run_id="", run_attempt=""):
    """Verify both native builder artifacts before packaging."""
    host_arch = arch or platform.machine()
    require(host_arch in ARCHES, f"Unsupported architecture: {host_arch}")
    commit = output("git", "rev-parse", "HEAD")
    version = workspace_version()
    reports = {}
    shared = None
    for target_arch in ARCHES:
        directory = artifacts / f"teatime-native-linux-{target_arch}"
        report_path = directory / "native.json"
        require(report_path.is_file() and not report_path.is_symlink(),
                f"Missing native metadata for {target_arch}")
        report = json.loads(report_path.read_text())
        require(report["arch"] == target_arch, f"Wrong arch metadata for {target_arch}")
        require(report["commit"] == commit, f"Commit mismatch for {target_arch}")
        require(report["version"] == version, f"Version mismatch for {target_arch}")
        if run_id:
            require(report.get("run_id") == run_id, f"Workflow run mismatch for {target_arch}")
        if run_attempt:
            require(report.get("run_attempt") == run_attempt,
                    f"Workflow attempt mismatch for {target_arch}")
        meta = (report["version"], report["protocol"], report.get("run_id", ""),
                report.get("run_attempt", ""))
        if shared is None:
            shared = meta
        require(shared == meta, "Native builds disagree on version, protocol or workflow run")
        hashes = report["sha256"]
        require(set(hashes) == set(NATIVE_FILES), f"Incomplete native binary list for {target_arch}")
        for rel in NATIVE_FILES:
            path = directory / rel
            require(digest(path) == hashes[rel], f"Changed native binary {rel} for {target_arch}")
        for rel in ("musl/teatime", "musl/teatimed"):
            verify_static_elf(directory / rel, target_arch)
        if target_arch == host_arch:
            for rel in NATIVE_FILES:
                (directory / rel).chmod(0o755)
            verify_versions(directory / "desktop/teatime", directory / "desktop/teatimed",
                            version, report["protocol"])
            verify_versions(directory / "musl/teatime", directory / "musl/teatimed",
                            version, report["protocol"])
        reports[target_arch] = report
    return reports


def record(directory, native_artifacts=None, require_all_musl=False):
    """Run on the native builder, on its own freshly built packages only."""
    version = workspace_version()
    arch = platform.machine()
    require(arch in ARCHES, f"Unsupported architecture: {arch}")
    archive, _, deb, musl_archive, _ = names(arch, version)
    hashes = checksums(directory, arch, version)
    fields = {"Package": "teatime", "Version": version, "Architecture": ARCHES[arch]}
    for field, expected in fields.items():
        require(output("dpkg-deb", "-f", directory / deb, field) == expected, f"Wrong {field} in {deb}")

    native_reports = None
    if native_artifacts is not None:
        require_all_musl = True
        native_reports = {}
        for target_arch in ARCHES:
            report_path = native_artifacts / f"teatime-native-linux-{target_arch}" / "native.json"
            require(report_path.is_file() and not report_path.is_symlink(),
                    f"Missing native metadata for {target_arch}")
            native_reports[target_arch] = json.loads(report_path.read_text())

    desktop_hashes = {}
    musl_hashes = {}
    bundled_hashes = {}
    with (
        tempfile.TemporaryDirectory() as root,
        tarfile.open(directory / archive) as tar,
        tarfile.open(directory / musl_archive) as musl_tar,
    ):
        root_path = Path(root)
        deb_root = root_path / "deb"
        musl_root = root_path / "musl"
        deb_root.mkdir()
        musl_root.mkdir()
        subprocess.run(["dpkg-deb", "-x", directory / deb, str(deb_root)], check=True)
        tar_prefix = archive.removesuffix(".tar.gz")
        for program in ("teatime", "teatimed"):
            binary = deb_root / "usr/bin" / program
            member = tar.getmember(f"{tar_prefix}/bin/{program}")
            require(member.isfile() and member.size == binary.stat().st_size, f"Bad {program} in {archive}")
            deb_digest = digest(binary)
            with tar.extractfile(member) as stream:
                require(stream_digest(stream) == deb_digest,
                        f"Different {program} binaries in {archive} and {deb}")
            desktop_hashes[program] = deb_digest
        protocol = verify_versions(deb_root / "usr/bin/teatime", deb_root / "usr/bin/teatimed", version)

        musl_prefix = musl_archive.removesuffix(".tar.gz")
        for program in ("teatime", "teatimed"):
            member = musl_tar.getmember(f"{musl_prefix}/bin/{program}")
            require(member.isfile(), f"Bad {program} in {musl_archive}")
            extracted = musl_root / program
            with musl_tar.extractfile(member) as stream:
                extracted.write_bytes(stream.read())
            extracted.chmod(0o755)
            verify_static_elf(extracted, arch)
            musl_hashes[program] = digest(extracted)
        verify_versions(musl_root / "teatime", musl_root / "teatimed", version, protocol)

        for remote_arch in ARCHES:
            rel_tar = f"{tar_prefix}/libexec/teatime/teatime-linux-{remote_arch}"
            deb_bin = deb_root / "usr/libexec/teatime" / f"teatime-linux-{remote_arch}"
            try:
                member = tar.getmember(rel_tar)
            except KeyError:
                member = None
            has_deb = deb_bin.exists() or deb_bin.is_symlink()
            if member is None and not has_deb:
                require(remote_arch != arch and not require_all_musl,
                        f"Missing bundled musl binary for {remote_arch}")
                continue
            require(member is not None and has_deb,
                    f"Inconsistent bundled musl binary for {remote_arch} between {archive} and {deb}")
            require(member.isfile() and member.size == deb_bin.stat().st_size,
                    f"Bad bundled musl binary for {remote_arch} in {archive}")
            deb_digest = digest(deb_bin)
            with tar.extractfile(member) as stream:
                require(stream_digest(stream) == deb_digest,
                        f"Different bundled {remote_arch} binaries in {archive} and {deb}")
            verify_static_elf(deb_bin, remote_arch)
            bundled_hashes[remote_arch] = deb_digest

        require(bundled_hashes[arch] == musl_hashes["teatime"],
                f"Bundled {arch} binary differs from standalone musl archive")
        if native_reports is not None:
            own = native_reports[arch]["sha256"]
            require(desktop_hashes["teatime"] == own["desktop/teatime"]
                    and desktop_hashes["teatimed"] == own["desktop/teatimed"],
                    f"Packaged desktop binaries differ from native build for {arch}")
            require(musl_hashes["teatime"] == own["musl/teatime"]
                    and musl_hashes["teatimed"] == own["musl/teatimed"],
                    f"Standalone musl binaries differ from native build for {arch}")
            for remote_arch in ARCHES:
                expected = native_reports[remote_arch]["sha256"]["musl/teatime"]
                require(bundled_hashes[remote_arch] == expected,
                        f"Bundled {remote_arch} binary differs from native build")

    write_json(directory / "build.json", {
        "arch": arch,
        "bundled_musl_sha256": bundled_hashes,
        "commit": output("git", "rev-parse", "HEAD"),
        "musl_sha256": musl_hashes,
        "protocol": protocol,
        "sha256": hashes,
        "version": version,
    })


def assemble(builds, destination, run, native, package, fuzz, audit):
    """Combine the two verified platform artifacts from one workflow run."""
    checks = {"native": native, "package": package, "fuzz": fuzz, "audit": audit}
    require(checks == PASSED, "Incomplete candidate checks")
    commit = output("git", "rev-parse", "HEAD")
    reports = {}
    raw_reports = {}
    versions = None
    files = []
    for arch in ARCHES:
        directory = builds / f"teatime-linux-{arch}"
        report = json.loads((directory / "build.json").read_text())
        require(report["commit"] == commit and report["arch"] == arch, f"Wrong build for {arch}")
        version, protocol = report["version"], report["protocol"]
        if versions is None:
            versions = (version, protocol)
        require(versions == (version, protocol), "Linux builds disagree on release or protocol version")
        hashes = checksums(directory, arch, version)
        require(report["sha256"] == hashes, f"Changed packages for {arch}")
        musl_hashes = report["musl_sha256"]
        bundled = report["bundled_musl_sha256"]
        require(set(musl_hashes) == {"teatime", "teatimed"}, f"Missing musl hashes for {arch}")
        require(set(bundled) == set(ARCHES), f"Missing bundled musl hashes for {arch}")
        require(bundled[arch] == musl_hashes["teatime"],
                f"Native bundled binary differs from standalone musl binary for {arch}")
        raw_reports[arch] = report
        reports[arch] = {
            "verify.sh": package,
            "sha256": hashes,
            "musl_sha256": musl_hashes,
            "bundled_musl_sha256": bundled,
        }
        files.extend(directory / name for name in hashes)

    for host_arch in ARCHES:
        for remote_arch in ARCHES:
            require(
                raw_reports[host_arch]["bundled_musl_sha256"][remote_arch]
                == raw_reports[remote_arch]["musl_sha256"]["teatime"],
                f"Bundled {remote_arch} binary in {host_arch} packages differs from {remote_arch} standalone build",
            )

    destination.mkdir()
    for path in files:
        shutil.copyfile(path, destination / path.name)
    version, protocol = versions
    write_json(destination / "manifest.json", {
        "commit": commit, "version": version, "protocol": protocol,
        "run": run, "checks": checks, "linux": reports,
    })


def stage(candidate, destination, tag, approved):
    """Only copy reviewed bytes. Never execute programs from a downloaded artifact."""
    path = candidate / "manifest.json"
    data = path.read_bytes()
    require(hashlib.sha256(data).hexdigest() == approved, "Manifest differs from the approved digest")
    manifest = json.loads(data)
    require(manifest["checks"] == PASSED, "Incomplete candidate checks")
    version = manifest["version"]
    require(re.fullmatch(VERSION, version) and tag == f"v{version}",
            "Tag does not match the candidate version")
    ref = f"refs/tags/{tag}"
    require(output("git", "cat-file", "-t", ref) == "tag", "Expected an annotated tag")
    require(output("git", "rev-parse", ref + "^{commit}") == manifest["commit"],
            "Tag does not point to the reviewed commit")

    if destination.exists():
        raise FileExistsError(destination)
    with tempfile.TemporaryDirectory(dir=destination.parent) as temp:
        staged = Path(temp) / "assets"
        staged.mkdir()
        for arch in ARCHES:
            report = manifest["linux"][arch]
            require(report["verify.sh"] == "success", f"Incomplete checks for {arch}")
            archive, sidecar, deb, musl_archive, musl_sidecar = names(arch, version)
            for name in (archive, sidecar, deb, musl_archive, musl_sidecar):
                path = candidate / name
                require(path.is_file() and not path.is_symlink(), f"Invalid package: {name}")
                shutil.copyfile(path, staged / name)
            hashes = checksums(staged, arch, version)
            require(hashes == report["sha256"], f"Changed packages for {arch}")
            for src_tar, src_sha, alias in (
                (archive, sidecar, f"teatime-linux-{arch}.tar.gz"),
                (musl_archive, musl_sidecar, f"teatime-linux-{arch}-musl.tar.gz"),
            ):
                shutil.copyfile(staged / src_tar, staged / alias)
                shutil.copyfile(staged / src_sha, staged / (alias + ".sha256"))
        staged.rename(destination)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(required=True)

    cmd = commands.add_parser("record-native", help=record_native.__doc__)
    cmd.set_defaults(action=record_native)
    cmd.add_argument("desktop_dir", type=Path)
    cmd.add_argument("musl_dir", type=Path)
    cmd.add_argument("destination", type=Path)
    cmd.add_argument("--run-id", default="")
    cmd.add_argument("--run-attempt", default="")

    cmd = commands.add_parser("verify-native", help=verify_native.__doc__)
    cmd.set_defaults(action=verify_native)
    cmd.add_argument("artifacts", type=Path)
    cmd.add_argument("--arch", default="")
    cmd.add_argument("--run-id", default="")
    cmd.add_argument("--run-attempt", default="")

    cmd = commands.add_parser("record", help=record.__doc__)
    cmd.set_defaults(action=record)
    cmd.add_argument("directory", type=Path)
    cmd.add_argument("--native-artifacts", type=Path, default=None)
    cmd.add_argument("--require-all-musl", action="store_true")

    cmd = commands.add_parser("assemble", help=assemble.__doc__)
    cmd.set_defaults(action=assemble)
    cmd.add_argument("builds", type=Path)
    cmd.add_argument("destination", type=Path)
    cmd.add_argument("run")
    cmd.add_argument("native")
    cmd.add_argument("package")
    cmd.add_argument("fuzz")
    cmd.add_argument("audit")

    cmd = commands.add_parser("stage", help=stage.__doc__)
    cmd.set_defaults(action=stage)
    cmd.add_argument("candidate", type=Path)
    cmd.add_argument("destination", type=Path)
    cmd.add_argument("tag")
    cmd.add_argument("approved")

    args = vars(parser.parse_args())
    try:
        action = args.pop("action")
        action(**args)
    except (OSError, ValueError, KeyError, subprocess.CalledProcessError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
