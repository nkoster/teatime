"""Offline Linux installer tests. Run with python3 packaging/linux/test_installer.py."""

import fcntl
import hashlib
import os
from pathlib import Path
import platform
import shutil
import subprocess
import tarfile
import tempfile
import unittest

INSTALLER = Path(__file__).resolve().parents[2] / "www/install.sh"
ARCH = platform.machine()
BASE = "https://github.com/nkoster/teatime/releases"
PROGRAMS = ("teatime", "teatimed")
DESKTOP = Path("applications/io.teatime.Terminal.desktop")
ICON = Path("icons/hicolor/128x128/apps/io.teatime.Terminal.png")
EXTRA_ICONS = tuple(
    Path(f"icons/hicolor/{rel}")
    for rel in (
        "16x16/apps/io.teatime.Terminal.png",
        "22x22/apps/io.teatime.Terminal.png",
        "24x24/apps/io.teatime.Terminal.png",
        "32x32/apps/io.teatime.Terminal.png",
        "48x48/apps/io.teatime.Terminal.png",
        "64x64/apps/io.teatime.Terminal.png",
        "256x256/apps/io.teatime.Terminal.png",
        "512x512/apps/io.teatime.Terminal.png",
        "scalable/apps/io.teatime.Terminal.svg",
    )
)


def executable(path, script):
    path.write_text("#!/bin/sh\nset -eu\n" + script)
    path.chmod(0o755)


class Installer(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.home = Path(temp.name)
        self.prefix = self.home / "test prefix"
        self.bin = self.prefix / "bin"
        self.bin.mkdir(parents=True)
        for name in PROGRAMS:
            (self.bin / name).write_text("previous " + name)
        self.requests = self.home / "requests"
        self.requests.touch()
        self.archive = self.home / "archive"
        self.digest = self.home / "digest"
        self.env = {
            "HOME": temp.name,
            "TMPDIR": temp.name,
            "PATH": temp.name + ":/usr/bin:/bin",
            "TEATIME_PREFIX": str(self.prefix),
        }
        executable(self.home / "curl", """
for url do :; done
echo "$url" >> "$HOME/requests"
case "$url" in
    *api.github.com*) echo '{"tag_name":"v9.9.9","prerelease":true}'; exit 0 ;;
    */latest/*) if [ -n "${DOWNLOAD_ERROR:-}" ]; then exit "$DOWNLOAD_ERROR"; fi ;;
esac
while [ "$1" != -o ]; do shift; done
case "$url" in
    *.sha256) cp "$HOME/digest" "$2" ;;
    *.tar.gz) cp "$HOME/archive" "$2" ;;
    *) exit 99 ;;
esac
""")
        executable(self.home / "mv", """
for dest do :; done
if [ "${FAULT:-}" = icon ] && [ "$dest" = "$HOME/.local/share/icons/hicolor/128x128/apps/io.teatime.Terminal.png" ]; then
    touch "$HOME/reached"
    exit 1
fi
if [ "${FAULT:-}" = extra_icon ] && [ "$dest" = "$HOME/.local/share/icons/hicolor/scalable/apps/io.teatime.Terminal.svg" ]; then
    touch "$HOME/reached"
    exit 1
fi
if [ "$dest" = "$TEATIME_PREFIX/bin/teatimed" ] && [ -n "${FAULT:-}" ]; then
    touch "$HOME/reached"
    case "$FAULT" in
        fail|restore) exit 1 ;;
        term) /bin/mv "$@"; kill -TERM "$PPID"; exit 0 ;;
    esac
fi
if [ "${FAULT:-}" = restore ] && [ -f "$HOME/reached" ]; then exit 1; fi
exec /bin/mv "$@"
""")

    def package(self, version="1.2.3", daemon="1.2.3", client="1.2.3", protocol=1, extra_icons=True):
        root = self.home / f"teatime-{version}-linux-{ARCH}"
        (root / "bin").mkdir(parents=True)
        assets = (DESKTOP, ICON, *EXTRA_ICONS) if extra_icons else (DESKTOP, ICON)
        for path in assets:
            target = root / "share" / path
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text("new")
        for name, value, wire in (("teatime", client, 1), ("teatimed", daemon, protocol)):
            if value is not None:
                executable(root / "bin" / name,
                           f'[ "$1" = --version ]\necho "{name} {value} protocol {wire}"\n')
        with tarfile.open(self.archive, "w:gz") as archive:
            archive.add(root, arcname=root.name)
        sha = hashlib.sha256(self.archive.read_bytes()).hexdigest()
        self.digest.write_text(f"{sha}  {root.name}.tar.gz\n")

    def install(self, *args, success=False, **env):
        run = subprocess.run(
            ["sh", "-s", "--", *args],
            input=INSTALLER.read_text(),
            env={**self.env, **env},
            text=True,
            capture_output=True,
            timeout=15,
        )
        self.assertEqual(run.returncode == 0, success, run.stdout + run.stderr)
        return self.requests.read_text().splitlines()

    def unchanged(self):
        self.assertEqual(sorted(p.name for p in self.bin.iterdir()), list(PROGRAMS))
        for name in PROGRAMS:
            self.assertEqual((self.bin / name).read_text(), "previous " + name)

    def test_stable_download_failures_never_switch_channel(self):
        self.package("9.9.9", "9.9.9", "9.9.9")
        for code in ("22", "28"):  # curl HTTP failure / timeout
            with self.subTest(code=code):
                self.requests.write_text("")
                urls = self.install(DOWNLOAD_ERROR=code)
                self.assertEqual(urls, [f"{BASE}/latest/download/teatime-linux-{ARCH}.tar.gz"])
                self.unchanged()

    def test_incomplete(self):
        self.package(daemon=None)
        self.install()
        self.unchanged()

    def test_checksum(self):
        self.package()
        self.digest.write_text("0" * 64 + self.digest.read_text()[64:])
        self.install()
        self.unchanged()

    def test_missing_checksum(self):
        self.package()
        self.digest.unlink()
        self.install()
        self.unchanged()

    def test_concurrent_upgrade(self):
        self.package()
        directory = os.open(self.bin, os.O_RDONLY)
        self.addCleanup(os.close, directory)
        fcntl.flock(directory, fcntl.LOCK_EX)
        self.install()
        self.unchanged()

    def test_wrong_version(self):
        self.package()
        self.install("--version", "v2.0.0")
        self.unchanged()

    def test_wrong_client(self):
        self.package(client="2.0.0")
        self.install()
        self.unchanged()

    def test_wrong_daemon(self):
        self.package(daemon="2.0.0")
        self.install()
        self.unchanged()

    def test_wrong_protocol(self):
        self.package(protocol=2)
        self.install()
        self.unchanged()

    def test_failed_upgrade(self):
        self.package()
        self.install(FAULT="fail")
        self.assertTrue((self.home / "reached").exists())
        self.unchanged()
        self.install(success=True)
        self.assert_installed("1.2.3")

    def test_interrupt_after_second_rename(self):
        self.package()
        self.install(FAULT="term")
        self.assertTrue((self.home / "reached").exists())
        self.unchanged()

    def test_preserve_backup_if_restore_fails(self):
        self.package()
        self.install(FAULT="restore")
        self.assertTrue((self.home / "reached").exists())
        (backup,) = self.bin.glob(".teatime.*/old")
        self.assertEqual(backup.read_text(), "previous teatime")
        self.assertEqual((self.bin / "teatimed").read_text(), "previous teatimed")

    def test_failed_first_install(self):
        self.package()
        for name in PROGRAMS:
            (self.bin / name).unlink()
        self.install(FAULT="fail")
        self.assertTrue((self.home / "reached").exists())
        self.assertEqual(list(self.bin.iterdir()), [])

    def test_failed_desktop_install(self):
        self.package()
        launcher = self.home / ".local/share" / DESKTOP
        launcher.parent.mkdir(parents=True)
        launcher.write_text("old")
        self.install(FAULT="icon")
        self.assertTrue((self.home / "reached").exists())
        self.unchanged()
        self.assertEqual(launcher.read_text(), "old")
        self.assertFalse((self.home / ".local/share" / ICON).exists())

    def test_failed_extra_icon_install_rolls_back(self):
        self.package()
        small = self.home / ".local/share" / EXTRA_ICONS[0]
        small.parent.mkdir(parents=True)
        small.write_text("old-small")
        self.install(FAULT="extra_icon")
        self.assertTrue((self.home / "reached").exists())
        self.unchanged()
        self.assertEqual(small.read_text(), "old-small")
        self.assertFalse((self.home / ".local/share" / ICON).exists())
        self.assertFalse((self.home / ".local/share" / EXTRA_ICONS[-1]).exists())

    def test_legacy_package_without_extra_icons(self):
        self.package(extra_icons=False)
        self.install(success=True)
        self.assert_installed("1.2.3")
        self.assertTrue((self.home / ".local/share" / ICON).is_file())
        self.assertFalse((self.home / ".local/share" / EXTRA_ICONS[0]).exists())

    def assert_installed(self, version):
        for name in PROGRAMS:
            output = subprocess.check_output([self.bin / name, "--version"], text=True)
            self.assertEqual(output.strip(), f"{name} {version} protocol 1")

    def test_stable(self):
        self.package()
        urls = self.install(success=True)
        url = f"{BASE}/latest/download/teatime-linux-{ARCH}.tar.gz"
        self.assertEqual(urls, [url, url + ".sha256"])
        self.assert_installed("1.2.3")

    def test_first_install_without_desktop(self):
        self.package()
        shutil.rmtree(self.prefix)
        self.install("--no-desktop", success=True, TEATIME_VERSION="1.2.3")
        self.assert_installed("1.2.3")
        self.assertFalse((self.home / ".local/share").exists())

    def test_prerelease_requires_explicit_tag(self):
        version = "1.2.3-rc.1"
        self.package(version, version, version)
        self.install()
        self.unchanged()
        self.requests.write_text("")
        urls = self.install("--version", "v" + version, success=True)
        url = f"{BASE}/download/v{version}/teatime-{version}-linux-{ARCH}.tar.gz"
        self.assertEqual(urls, [url, url + ".sha256"])
        self.assert_installed(version)

    def test_dry_run(self):
        self.assertEqual(self.install("--dry-run", success=True), [])
        self.unchanged()

    @unittest.skipUnless(os.getenv("TEATIME_TEST_PACKAGE"), "requires a Linux package")
    def test_host_package(self):
        archive = Path(os.environ["TEATIME_TEST_PACKAGE"])
        shutil.copyfile(archive, self.archive)
        shutil.copyfile(str(archive) + ".sha256", self.digest)
        version = archive.name.removeprefix("teatime-").removesuffix(f"-linux-{ARCH}.tar.gz")
        self.install("--version", version, success=True)
        for name in PROGRAMS:
            output = subprocess.check_output([self.bin / name, "--version"], text=True)
            self.assertTrue(output.startswith(f"{name} {version} protocol "))
        for path in (DESKTOP, ICON, *EXTRA_ICONS):
            self.assertGreater((self.home / ".local/share" / path).stat().st_size, 0)


if __name__ == "__main__":
    unittest.main()
