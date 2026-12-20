"""Offline exercises for Linux candidate selection and release staging."""

import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import candidate


class Candidate(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        root = Path(temp.name)
        self.builds = root / "builds"
        self.bundle = root / "candidate"
        self.dist = root / "dist"
        self.arm = self.builds / "teatime-linux-aarch64"
        self.manifest = self.bundle / "manifest.json"
        self.tag = "v1.2.3"

        # Exercise real annotated and lightweight tags in a disposable repository.
        env = patch.dict(os.environ, {
            "PATH": os.environ["PATH"], "HOME": temp.name, "GIT_CONFIG_NOSYSTEM": "1",
            "GIT_DIR": str(root / "repo"), "GIT_WORK_TREE": temp.name,
            "GIT_AUTHOR_NAME": "Test", "GIT_AUTHOR_EMAIL": "test@example.org",
            "GIT_COMMITTER_NAME": "Test", "GIT_COMMITTER_EMAIL": "test@example.org",
        }, clear=True)
        env.start()
        self.addCleanup(env.stop)
        self.git("init", "-q")
        self.git("commit", "--allow-empty", "-qm", "candidate")
        self.commit = self.git("rev-parse", "HEAD")
        for arch, deb_arch in (("x86_64", "amd64"), ("aarch64", "arm64")):
            directory = self.builds / f"teatime-linux-{arch}"
            directory.mkdir(parents=True)
            tar = directory / f"teatime-1.2.3-linux-{arch}.tar.gz"
            tar.write_text(arch)
            (directory / (tar.name + ".sha256")).write_text(f"{candidate.digest(tar)}  {tar.name}\n")
            (directory / f"teatime_1.2.3_{deb_arch}.deb").write_text(deb_arch)
            candidate.write_json(directory / "build.json", {
                "commit": self.commit, "arch": arch, "version": "1.2.3", "protocol": "1",
                "sha256": {p.name: hashlib.sha256(p.read_bytes()).hexdigest() for p in directory.iterdir()},
            })

    def git(self, *args):
        return subprocess.check_output(["git", *args], text=True).strip()

    def assemble(self):
        candidate.assemble(self.builds, self.bundle, "test-run", "success", "success", "success")
        self.approved = candidate.digest(self.manifest)

    def stage(self):
        candidate.stage(self.bundle, self.dist, self.tag, self.approved)

    def test_only_reviewed_assets_and_installer_aliases(self):
        (self.arm / "stale.deb").write_text("stale")
        self.assemble()
        manifest = json.loads(self.manifest.read_text())
        self.assertEqual(manifest["commit"], self.commit)
        self.assertEqual(manifest["run"], "test-run")
        self.assertEqual(set(manifest["linux"]), {"aarch64", "x86_64"})
        self.assertEqual(len(list(self.bundle.iterdir())), 7)
        (self.bundle / "unexpected").write_text("unreviewed")
        self.git("tag", "-a", self.tag, "-m", "notes")
        self.stage()
        self.assertEqual(len(list(self.dist.iterdir())), 10)
        for arch in ("x86_64", "aarch64"):
            for name, sha in manifest["linux"][arch]["sha256"].items():
                self.assertEqual(candidate.digest(self.dist / name), sha)
            for ext in (".tar.gz", ".tar.gz.sha256"):
                self.assertEqual((self.dist / f"teatime-linux-{arch}{ext}").read_bytes(),
                                 (self.bundle / f"teatime-1.2.3-linux-{arch}{ext}").read_bytes())
        with self.assertRaises(FileExistsError):
            self.stage()

    def test_incomplete_checks(self):
        for i, status in enumerate(("failure", "cancelled", "skipped")):
            results = ["success"] * 3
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
        path = next(self.arm.glob("*.sha256"))
        path.write_text(path.read_text().replace("aarch64", "x86_64"))
        report = json.loads((self.arm / "build.json").read_text())
        report["sha256"][path.name] = candidate.digest(path)
        candidate.write_json(self.arm / "build.json", report)
        with self.assertRaisesRegex(ValueError, "Bad checksum"):
            self.assemble()

    def test_changed_or_missing_deb(self):
        path = self.arm / "teatime_1.2.3_arm64.deb"
        path.write_text("changed")
        with self.assertRaisesRegex(ValueError, "Changed packages"):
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
        tar = self.bundle / "teatime-1.2.3-linux-aarch64.tar.gz"
        tar.write_text("changed")
        (self.bundle / (tar.name + ".sha256")).write_text(f"{candidate.digest(tar)}  {tar.name}\n")
        with self.assertRaisesRegex(ValueError, "Changed packages"):
            self.stage()
        self.assertFalse(self.dist.exists())


if __name__ == "__main__":
    unittest.main()
