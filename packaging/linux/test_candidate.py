"""Offline exercises for Linux candidate selection and release staging."""

import hashlib
import json
import os
from pathlib import Path
import platform
import struct
import subprocess
import tarfile
import tempfile
import unittest
from unittest.mock import patch

import candidate

HOST_ARCH = platform.machine()
OTHER_ARCH = "aarch64" if HOST_ARCH == "x86_64" else "x86_64"


def write_executable(path, script):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("#!/bin/sh\nset -eu\n" + script)
    path.chmod(0o755)


def make_elf(arch, with_interp=False, with_needed=False):
    """Build a minimal valid ELF64 file that binutils readelf parses."""
    machine = 62 if arch == "x86_64" else 183
    phdrs = []
    payload = bytearray()
    base_off = 64

    if with_interp or with_needed:
        phnum = 1 + int(with_interp) + int(with_needed)
        data_off = base_off + phnum * 56
        if with_interp:
            interp_bytes = b"/lib64/ld-linux-x86-64.so.2\x00"
            interp_off = data_off + len(payload)
            payload.extend(interp_bytes)
            # PT_INTERP = 3
            phdrs.append(struct.pack("<IIQQQQQQ", 3, 4, interp_off, interp_off, interp_off,
                                     len(interp_bytes), len(interp_bytes), 1))
        if with_needed:
            while (data_off + len(payload)) % 8:
                payload.append(0)
            strtab = b"\x00libc.so.6\x00"
            strtab_off = data_off + len(payload)
            payload.extend(strtab)
            while (data_off + len(payload)) % 8:
                payload.append(0)
            dyn_off = data_off + len(payload)
            dyn = (
                struct.pack("<QQ", 5, strtab_off)     # DT_STRTAB
                + struct.pack("<QQ", 10, len(strtab)) # DT_STRSZ
                + struct.pack("<QQ", 1, 1)            # DT_NEEDED ("libc.so.6")
                + struct.pack("<QQ", 0, 0)            # DT_NULL
            )
            payload.extend(dyn)
            # PT_DYNAMIC = 2
            phdrs.append(struct.pack("<IIQQQQQQ", 2, 6, dyn_off, dyn_off, dyn_off,
                                     len(dyn), len(dyn), 8))
        total_size = data_off + len(payload)
        # PT_LOAD = 1 mapping the whole file 1:1
        phdrs.insert(0, struct.pack("<IIQQQQQQ", 1, 5, 0, 0, 0, total_size, total_size, 0x1000))
        e_phoff = base_off
        e_phentsize = 56
        e_phnum = len(phdrs)
    else:
        e_phoff = 0
        e_phentsize = 0
        e_phnum = 0

    ehdr = struct.pack(
        "<16sHHIQQQIHHHHHH",
        b"\x7fELF\x02\x01\x01" + b"\x00" * 9,
        3,  # ET_DYN
        machine,
        1,  # EV_CURRENT
        0,
        e_phoff,
        0,
        0,
        64,
        e_phentsize,
        e_phnum,
        0,
        0,
        0,
    )
    return ehdr + b"".join(phdrs) + bytes(payload)


def build_package_set(
    directory,
    arch,
    version,
    protocol,
    desktop_client,
    desktop_daemon,
    musl_client,
    musl_daemon,
    bundled,
    deb_bundled=None,
):
    deb_arch = candidate.ARCHES[arch]
    directory.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as stage_str:
        stage = Path(stage_str)
        # Desktop tarball
        desktop_name = f"teatime-{version}-linux-{arch}"
        desktop_root = stage / desktop_name
        (desktop_root / "bin").mkdir(parents=True)
        for prog, src in (("teatime", desktop_client), ("teatimed", desktop_daemon)):
            dest = desktop_root / "bin" / prog
            dest.write_bytes(src.read_bytes())
            dest.chmod(0o755)
        if bundled:
            libexec = desktop_root / "libexec/teatime"
            libexec.mkdir(parents=True)
            for remote_arch, src in bundled.items():
                dest = libexec / f"teatime-linux-{remote_arch}"
                dest.write_bytes(src.read_bytes())
                dest.chmod(0o755)
        tar_path = directory / f"{desktop_name}.tar.gz"
        with tarfile.open(tar_path, "w:gz") as tar:
            tar.add(desktop_root, arcname=desktop_name)
        (directory / (tar_path.name + ".sha256")).write_text(
            f"{candidate.digest(tar_path)}  {tar_path.name}\n"
        )

        # Debian package
        deb_root = stage / "deb"
        (deb_root / "DEBIAN").mkdir(parents=True)
        (deb_root / "DEBIAN").chmod(0o755)
        (deb_root / "usr/bin").mkdir(parents=True)
        for prog, src in (("teatime", desktop_client), ("teatimed", desktop_daemon)):
            dest = deb_root / "usr/bin" / prog
            dest.write_bytes(src.read_bytes())
            dest.chmod(0o755)
        deb_payloads = bundled if deb_bundled is None else deb_bundled
        if deb_payloads:
            libexec = deb_root / "usr/libexec/teatime"
            libexec.mkdir(parents=True)
            for remote_arch, src in deb_payloads.items():
                dest = libexec / f"teatime-linux-{remote_arch}"
                dest.write_bytes(src.read_bytes())
                dest.chmod(0o755)
        (deb_root / "DEBIAN/control").write_text(
            f"Package: teatime\nVersion: {version}\nArchitecture: {deb_arch}\n"
            "Maintainer: Test <test@example.org>\nDescription: Test\n"
        )
        subprocess.run(
            ["dpkg-deb", "--root-owner-group", "--build", str(deb_root),
             str(directory / f"teatime_{version}_{deb_arch}.deb")],
            check=True,
            stdout=subprocess.DEVNULL,
        )

        # Standalone musl tarball
        musl_name = f"teatime-{version}-linux-{arch}-musl"
        musl_root = stage / musl_name
        (musl_root / "bin").mkdir(parents=True)
        for prog, src in (("teatime", musl_client), ("teatimed", musl_daemon)):
            dest = musl_root / "bin" / prog
            dest.write_bytes(src.read_bytes())
            dest.chmod(0o755)
        musl_tar_path = directory / f"{musl_name}.tar.gz"
        with tarfile.open(musl_tar_path, "w:gz") as tar:
            tar.add(musl_root, arcname=musl_name)
        (directory / (musl_tar_path.name + ".sha256")).write_text(
            f"{candidate.digest(musl_tar_path)}  {musl_tar_path.name}\n"
        )


class Candidate(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.builds = self.root / "builds"
        self.bundle = self.root / "candidate"
        self.dist = self.root / "dist"
        self.arm = self.builds / "teatime-linux-aarch64"
        self.manifest = self.bundle / "manifest.json"
        self.tag = "v1.2.3"

        # Exercise real annotated and lightweight tags in a disposable repository.
        env = patch.dict(os.environ, {
            "PATH": os.environ["PATH"], "HOME": temp.name, "GIT_CONFIG_NOSYSTEM": "1",
            "GIT_DIR": str(self.root / "repo"), "GIT_WORK_TREE": temp.name,
            "GIT_AUTHOR_NAME": "Test", "GIT_AUTHOR_EMAIL": "test@example.org",
            "GIT_COMMITTER_NAME": "Test", "GIT_COMMITTER_EMAIL": "test@example.org",
        }, clear=True)
        env.start()
        self.addCleanup(env.stop)
        self.git("init", "-q")
        self.git("commit", "--allow-empty", "-qm", "candidate")
        self.commit = self.git("rev-parse", "HEAD")

        self.musl_client_hashes = {
            arch: hashlib.sha256(f"musl-teatime-{arch}".encode()).hexdigest()
            for arch in candidate.ARCHES
        }
        self.musl_daemon_hashes = {
            arch: hashlib.sha256(f"musl-teatimed-{arch}".encode()).hexdigest()
            for arch in candidate.ARCHES
        }
        for arch, deb_arch in (("x86_64", "amd64"), ("aarch64", "arm64")):
            directory = self.builds / f"teatime-linux-{arch}"
            directory.mkdir(parents=True)
            tar = directory / f"teatime-1.2.3-linux-{arch}.tar.gz"
            tar.write_text(arch)
            (directory / (tar.name + ".sha256")).write_text(f"{candidate.digest(tar)}  {tar.name}\n")
            (directory / f"teatime_1.2.3_{deb_arch}.deb").write_text(deb_arch)
            musl_tar = directory / f"teatime-1.2.3-linux-{arch}-musl.tar.gz"
            musl_tar.write_text(arch + "-musl")
            (directory / (musl_tar.name + ".sha256")).write_text(
                f"{candidate.digest(musl_tar)}  {musl_tar.name}\n"
            )
            candidate.write_json(directory / "build.json", {
                "commit": self.commit, "arch": arch, "version": "1.2.3", "protocol": "1",
                "sha256": {p.name: hashlib.sha256(p.read_bytes()).hexdigest() for p in directory.iterdir()},
                "musl_sha256": {
                    "teatime": self.musl_client_hashes[arch],
                    "teatimed": self.musl_daemon_hashes[arch],
                },
                "bundled_musl_sha256": dict(self.musl_client_hashes),
            })

    def git(self, *args):
        return subprocess.check_output(["git", *args], text=True).strip()

    def assemble(self):
        candidate.assemble(self.builds, self.bundle, "test-run", "success", "success", "success", "success")
        self.approved = candidate.digest(self.manifest)

    def stage(self):
        candidate.stage(self.bundle, self.dist, self.tag, self.approved)

    def test_verify_static_elf(self):
        for arch in ("x86_64", "aarch64"):
            other = "aarch64" if arch == "x86_64" else "x86_64"
            static_bin = self.root / f"static-{arch}"
            static_bin.write_bytes(make_elf(arch))
            candidate.verify_static_elf(static_bin, arch)
            with self.assertRaisesRegex(ValueError, "Unexpected ELF machine"):
                candidate.verify_static_elf(static_bin, other)

        interp_bin = self.root / "with-interp"
        interp_bin.write_bytes(make_elf("x86_64", with_interp=True))
        with self.assertRaisesRegex(ValueError, "PT_INTERP"):
            candidate.verify_static_elf(interp_bin, "x86_64")

        needed_bin = self.root / "with-needed"
        needed_bin.write_bytes(make_elf("x86_64", with_needed=True))
        with self.assertRaisesRegex(ValueError, "NEEDED"):
            candidate.verify_static_elf(needed_bin, "x86_64")

        with self.assertRaises(ValueError):
            candidate.verify_static_elf(Path("/bin/sh"), HOST_ARCH)

    def _make_native_artifacts(self, base, version="1.2.3", protocol="1", run_id="42", run_attempt="1"):
        for arch in candidate.ARCHES:
            dest = base / f"teatime-native-linux-{arch}"
            for kind in ("desktop", "musl"):
                for prog in ("teatime", "teatimed"):
                    p = dest / kind / prog
                    write_executable(
                        p,
                        f'# {arch}-{kind}-{prog}\n[ "$1" = --version ]\necho "{prog} {version} protocol {protocol}"\n',
                    )
            hashes = {rel: candidate.digest(dest / rel) for rel in candidate.NATIVE_FILES}
            candidate.write_json(dest / "native.json", {
                "arch": arch,
                "commit": self.commit,
                "protocol": protocol,
                "run_attempt": run_attempt,
                "run_id": run_id,
                "sha256": hashes,
                "version": version,
            })

    def test_record_native_and_verify_native(self):
        native_dir = self.root / "native-artifacts"
        self._make_native_artifacts(native_dir)
        # Simulate GitHub Actions download-artifact stripping execute bits.
        for arch in candidate.ARCHES:
            for rel in candidate.NATIVE_FILES:
                (native_dir / f"teatime-native-linux-{arch}" / rel).chmod(0o644)

        with (
            patch.object(candidate, "workspace_version", return_value="1.2.3"),
            patch.object(candidate, "verify_static_elf"),
        ):
            reports = candidate.verify_native(native_dir, arch=HOST_ARCH, run_id="42", run_attempt="1")
            self.assertEqual(set(reports), set(candidate.ARCHES))

            # Mismatched run_id
            with self.assertRaisesRegex(ValueError, "Workflow run mismatch"):
                candidate.verify_native(native_dir, arch=HOST_ARCH, run_id="99", run_attempt="1")

            # Mismatched commit/version/protocol/run_id between architectures
            other_meta = native_dir / f"teatime-native-linux-{OTHER_ARCH}" / "native.json"
            original = json.loads(other_meta.read_text())
            for field, bad_value in (("commit", "deadbeef"), ("version", "9.9.9"),
                                     ("protocol", "2"), ("run_id", "43"), ("run_attempt", "2")):
                candidate.write_json(other_meta, {**original, field: bad_value})
                with self.subTest(field=field), self.assertRaises(ValueError):
                    candidate.verify_native(native_dir, arch=HOST_ARCH)
            candidate.write_json(other_meta, original)

            # Tampered musl binary hash
            tampered = native_dir / f"teatime-native-linux-{OTHER_ARCH}" / "musl/teatime"
            tampered.write_text("tampered")
            with self.assertRaisesRegex(ValueError, "Changed native binary"):
                candidate.verify_native(native_dir, arch=HOST_ARCH)

    def test_record_verifies_bundled_and_standalone_musl_packages(self):
        native_dir = self.root / "native-artifacts"
        self._make_native_artifacts(native_dir)
        own = native_dir / f"teatime-native-linux-{HOST_ARCH}"
        other = native_dir / f"teatime-native-linux-{OTHER_ARCH}"
        bundled = {
            HOST_ARCH: own / "musl/teatime",
            OTHER_ARCH: other / "musl/teatime",
        }
        pkg_dir = self.root / "pkgs"
        build_package_set(
            pkg_dir, HOST_ARCH, "1.2.3", "1",
            own / "desktop/teatime", own / "desktop/teatimed",
            own / "musl/teatime", own / "musl/teatimed",
            bundled,
        )
        with (
            patch.object(candidate, "workspace_version", return_value="1.2.3"),
            patch.object(candidate, "verify_static_elf"),
        ):
            candidate.record(pkg_dir, native_artifacts=native_dir, require_all_musl=True)
            report = json.loads((pkg_dir / "build.json").read_text())
            self.assertEqual(report["bundled_musl_sha256"][HOST_ARCH],
                             report["musl_sha256"]["teatime"])
            self.assertEqual(report["bundled_musl_sha256"][OTHER_ARCH],
                             candidate.digest(other / "musl/teatime"))

            # Missing cross-arch bundled binary fails when require_all_musl=True
            missing_dir = self.root / "pkgs-missing"
            build_package_set(
                missing_dir, HOST_ARCH, "1.2.3", "1",
                own / "desktop/teatime", own / "desktop/teatimed",
                own / "musl/teatime", own / "musl/teatimed",
                {HOST_ARCH: own / "musl/teatime"},
            )
            with self.assertRaisesRegex(ValueError, f"Missing bundled musl binary for {OTHER_ARCH}"):
                candidate.record(missing_dir, require_all_musl=True)
            # Local mode (without require_all_musl) still succeeds with native only
            candidate.record(missing_dir)

            # Tarball vs .deb bundled mismatch fails
            mismatch_dir = self.root / "pkgs-mismatch"
            alt_other = self.root / "alt-other"
            alt_other.write_text("different-other")
            build_package_set(
                mismatch_dir, HOST_ARCH, "1.2.3", "1",
                own / "desktop/teatime", own / "desktop/teatimed",
                own / "musl/teatime", own / "musl/teatimed",
                bundled,
                deb_bundled={HOST_ARCH: own / "musl/teatime", OTHER_ARCH: alt_other},
            )
            with self.assertRaisesRegex(ValueError, "Different bundled|Bad bundled"):
                candidate.record(mismatch_dir, native_artifacts=native_dir, require_all_musl=True)

            # Bundled cross-arch binary differing from native builder fails
            wrong_native_dir = self.root / "pkgs-wrong-native"
            build_package_set(
                wrong_native_dir, HOST_ARCH, "1.2.3", "1",
                own / "desktop/teatime", own / "desktop/teatimed",
                own / "musl/teatime", own / "musl/teatimed",
                {HOST_ARCH: own / "musl/teatime", OTHER_ARCH: alt_other},
            )
            with self.assertRaisesRegex(ValueError, "differs from native build"):
                candidate.record(wrong_native_dir, native_artifacts=native_dir, require_all_musl=True)

    def test_only_reviewed_assets_and_installer_aliases(self):
        (self.arm / "stale.deb").write_text("stale")
        self.assemble()
        manifest = json.loads(self.manifest.read_text())
        self.assertEqual(manifest["commit"], self.commit)
        self.assertEqual(manifest["run"], "test-run")
        self.assertEqual(set(manifest["linux"]), {"aarch64", "x86_64"})
        # 5 versioned files per arch (10) + manifest.json = 11
        self.assertEqual(len(list(self.bundle.iterdir())), 11)
        (self.bundle / "unexpected").write_text("unreviewed")
        self.git("tag", "-a", self.tag, "-m", "notes")
        self.stage()
        # 10 versioned + 4 desktop aliases + 4 musl aliases = 18
        self.assertEqual(len(list(self.dist.iterdir())), 18)
        for arch in ("x86_64", "aarch64"):
            for name, sha in manifest["linux"][arch]["sha256"].items():
                self.assertEqual(candidate.digest(self.dist / name), sha)
            for suffix in ("", "-musl"):
                for ext in (".tar.gz", ".tar.gz.sha256"):
                    self.assertEqual(
                        (self.dist / f"teatime-linux-{arch}{suffix}{ext}").read_bytes(),
                        (self.bundle / f"teatime-1.2.3-linux-{arch}{suffix}{ext}").read_bytes(),
                    )
        with self.assertRaises(FileExistsError):
            self.stage()

    def test_cross_arch_bundled_musl_mismatch_rejected(self):
        path = self.arm / "build.json"
        report = json.loads(path.read_text())
        report["bundled_musl_sha256"]["x86_64"] = "0" * 64
        candidate.write_json(path, report)
        with self.assertRaisesRegex(ValueError, "differs from x86_64 standalone build"):
            self.assemble()
        self.assertFalse(self.bundle.exists())

    def test_incomplete_checks(self):
        for i, status in enumerate(("failure", "cancelled", "skipped", "failure")):
            results = ["success"] * 4
            results[i] = status
            with self.assertRaisesRegex(ValueError, "Incomplete"):
                candidate.assemble(self.builds, self.bundle, "test-run", *results)
        self.assertFalse(self.bundle.exists())

    def test_mixed_builds(self):
        path = self.arm / "build.json"
        report = json.loads(path.read_text())
        for field in ("version", "protocol", "arch", "commit"):
            candidate.write_json(path, {**report, field: "9.9.9"})
            with self.subTest(field=field), self.assertRaises(ValueError):
                self.assemble()
        self.assertFalse(self.bundle.exists())

    def test_missing_architecture(self):
        self.arm.rename(self.builds / "other")
        with self.assertRaises(FileNotFoundError):
            self.assemble()
        self.assertFalse(self.bundle.exists())

    def test_bad_sidecar_even_with_matching_build_digest(self):
        for pattern in ("teatime-1.2.3-linux-aarch64.tar.gz.sha256",
                        "teatime-1.2.3-linux-aarch64-musl.tar.gz.sha256"):
            with self.subTest(sidecar=pattern):
                path = self.arm / pattern
                original = path.read_text()
                path.write_text(original.replace("aarch64", "x86_64"))
                report = json.loads((self.arm / "build.json").read_text())
                orig_sha = report["sha256"][path.name]
                report["sha256"][path.name] = candidate.digest(path)
                candidate.write_json(self.arm / "build.json", report)
                with self.assertRaisesRegex(ValueError, "Bad checksum"):
                    self.assemble()
                path.write_text(original)
                report["sha256"][path.name] = orig_sha
                candidate.write_json(self.arm / "build.json", report)

    def test_changed_or_missing_deb(self):
        path = self.arm / "teatime_1.2.3_arm64.deb"
        path.write_text("changed")
        with self.assertRaisesRegex(ValueError, "Changed packages"):
            self.assemble()
        path.unlink()
        with self.assertRaisesRegex(ValueError, "Missing"):
            self.assemble()

    def test_changed_or_missing_musl_archive(self):
        path = self.arm / "teatime-1.2.3-linux-aarch64-musl.tar.gz"
        path.write_text("changed")
        with self.assertRaisesRegex(ValueError, "Bad checksum"):
            self.assemble()
        path.unlink()
        with self.assertRaisesRegex(ValueError, "Missing"):
            self.assemble()

    def test_lightweight_tag(self):
        self.assemble()
        self.git("tag", self.tag)
        with self.assertRaisesRegex(ValueError, "annotated"):
            self.stage()

    def test_other_commit_or_version(self):
        self.assemble()
        self.git("commit", "--allow-empty", "-qm", "later")
        self.git("tag", "-a", self.tag, "-m", "notes")
        with self.assertRaisesRegex(ValueError, "reviewed commit"):
            self.stage()
        self.tag = "v1.2.4"
        with self.assertRaisesRegex(ValueError, "version"):
            self.stage()

    def test_changes_after_review(self):
        self.assemble()
        self.git("tag", "-a", self.tag, "-m", "notes")
        (self.bundle / "teatime_1.2.3_arm64.deb").write_text("changed")
        with self.assertRaisesRegex(ValueError, "Changed packages"):
            self.stage()
        self.manifest.write_text("{}")
        with self.assertRaisesRegex(ValueError, "approved digest"):
            self.stage()
        self.assertFalse(self.dist.exists())

    def test_changed_tarball_and_sidecar_after_review(self):
        self.assemble()
        self.git("tag", "-a", self.tag, "-m", "notes")
        for tar_name in ("teatime-1.2.3-linux-aarch64.tar.gz",
                         "teatime-1.2.3-linux-aarch64-musl.tar.gz"):
            with self.subTest(tar=tar_name):
                tar = self.bundle / tar_name
                orig = tar.read_bytes()
                orig_sha = (self.bundle / (tar_name + ".sha256")).read_bytes()
                tar.write_text("changed")
                (self.bundle / (tar_name + ".sha256")).write_text(
                    f"{candidate.digest(tar)}  {tar_name}\n"
                )
                with self.assertRaisesRegex(ValueError, "Changed packages"):
                    self.stage()
                tar.write_bytes(orig)
                (self.bundle / (tar_name + ".sha256")).write_bytes(orig_sha)
        self.assertFalse(self.dist.exists())


if __name__ == "__main__":
    unittest.main()
