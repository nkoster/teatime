"""Record native Linux builds, assemble a candidate and stage approved assets offline."""

import argparse
import hashlib
import json
from pathlib import Path
import platform
import re
import shutil
import subprocess
import tarfile
import tempfile

ARCHES = {"x86_64": "amd64", "aarch64": "arm64"}
VERSION = r"[0-9]+\.[0-9]+\.[0-9]+"
PASSED = {"native": "success", "fuzz": "success", "audit": "success"}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def output(*args):
    return subprocess.check_output(args, text=True).strip()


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


def names(arch, version):
    require(re.fullmatch(VERSION, version), "Invalid release version")
    archive = f"teatime-{version}-linux-{arch}.tar.gz"
    return archive, archive + ".sha256", f"teatime_{version}_{ARCHES[arch]}.deb"


def checksums(directory, arch, version):
    archive, sidecar, deb = names(arch, version)
    hashes = {name: digest(directory / name) for name in (archive, sidecar, deb)}
    expected = f"{hashes[archive]}  {archive}\n".encode()
    require((directory / sidecar).read_bytes() == expected, f"Bad checksum file: {sidecar}")
    return hashes


def record(directory):
    """Run on the native builder, on its own freshly built packages only."""
    metadata = output("cargo", "metadata", "--locked", "--no-deps", "--format-version", "1")
    packages = json.loads(metadata)["packages"]
    (version,) = [pkg["version"] for pkg in packages if pkg["name"] == "teatime"]
    arch = platform.machine()
    archive, _, deb = names(arch, version)
    hashes = checksums(directory, arch, version)
    fields = {"Package": "teatime", "Version": version, "Architecture": ARCHES[arch]}
    for field, expected in fields.items():
        require(output("dpkg-deb", "-f", directory / deb, field) == expected, f"Wrong {field} in {deb}")

    with tempfile.TemporaryDirectory() as root, tarfile.open(directory / archive) as tar:
        subprocess.run(["dpkg-deb", "-x", directory / deb, root], check=True)
        for program in ("teatime", "teatimed"):
            binary = Path(root) / "usr/bin" / program
            member = tar.getmember(f"{archive.removesuffix('.tar.gz')}/bin/{program}")
            require(member.isfile() and member.size == binary.stat().st_size, f"Bad {program} in {archive}")
            with tar.extractfile(member) as stream:
                require(stream_digest(stream) == digest(binary),
                        f"Different {program} binaries in {archive} and {deb}")
        client = output(Path(root) / "usr/bin/teatime", "--version")
        match = re.fullmatch(rf"teatime {re.escape(version)} protocol ([0-9]+)", client)
        require(match, "Unexpected client version")
        protocol = match[1]
        daemon = output(Path(root) / "usr/bin/teatimed", "--version")
        require(daemon == f"teatimed {version} protocol {protocol}", "Unexpected daemon version")

    write_json(directory / "build.json", {
        "commit": output("git", "rev-parse", "HEAD"), "version": version,
        "protocol": protocol, "arch": arch, "sha256": hashes,
    })


def assemble(builds, destination, run, native, fuzz, audit):
    """Combine the two verified platform artifacts from one workflow run."""
    checks = {"native": native, "fuzz": fuzz, "audit": audit}
    require(checks == PASSED, "Incomplete candidate checks")
    commit = output("git", "rev-parse", "HEAD")
    reports = {}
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
        reports[arch] = {"verify.sh": native, "sha256": hashes}
        files.extend(directory / name for name in hashes)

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
            archive, sidecar, deb = names(arch, version)
            for name in (archive, sidecar, deb):
                path = candidate / name
                require(path.is_file() and not path.is_symlink(), f"Invalid package: {name}")
                shutil.copyfile(path, staged / name)
            hashes = checksums(staged, arch, version)
            require(hashes == report["sha256"], f"Changed packages for {arch}")
            alias = f"teatime-linux-{arch}.tar.gz"
            shutil.copyfile(staged / archive, staged / alias)
            shutil.copyfile(staged / sidecar, staged / (alias + ".sha256"))
        staged.rename(destination)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(required=True)
    for action, paths, values in (
        (record, ["directory"], []),
        (assemble, ["builds", "destination"], ["run", "native", "fuzz", "audit"]),
        (stage, ["candidate", "destination"], ["tag", "approved"]),
    ):
        command = commands.add_parser(action.__name__, help=action.__doc__)
        command.set_defaults(action=action)
        for name in paths:
            command.add_argument(name, type=Path)
        for name in values:
            command.add_argument(name)
    args = vars(parser.parse_args())
    try:
        action = args.pop("action")
        action(**args)
    except (OSError, ValueError, KeyError, subprocess.CalledProcessError) as error:
        parser.error(str(error))
