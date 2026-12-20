"""Offline checks for the links and configuration examples in this checkout."""

from html.parser import HTMLParser
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import subprocess
import tempfile
import unittest
from urllib.parse import unquote, urlsplit


CLIENT = (Path(os.environ.get("CARGO_TARGET_DIR", "target")) / "release/teatime").resolve()
GUIDE = Path("docs/configuration.md").read_text(encoding="utf-8")
FIXTURES = Path("crates/teatime/tests/fixtures/config")
REPO_URL = "https://github.com/nkoster/teatime/blob/master/"


class Website(HTMLParser):
    def __init__(self):
        super().__init__()
        self.links = []
        self.ids = set()

    def handle_starttag(self, tag, attrs):
        for key, value in attrs:
            if key == "id":
                self.ids.add(value)
            elif key in ("href", "src"):
                self.links.append(value)


class Documentation(unittest.TestCase):
    def test_local_links(self):
        files = subprocess.check_output(["git", "ls-files", "-z", "*.md"], text=True)
        links = []
        anchors = {}
        for file in filter(None, files.split("\0")):
            path = Path(file)
            body = re.sub(r"(?ms)^```.*?^``` *$", "", path.read_text(encoding="utf-8"))
            # Inline links, reference definitions and ATX headings used in this repo.
            links.extend((path, url) for url in re.findall(r"\]\(([^)\s]+)", body))
            links.extend((path, url) for url in re.findall(r"(?m)^\[[^\]]+\]:\s+(\S+)", body))
            anchors[path] = {
                re.sub(r"[^\w -]", "", title.lower()).replace(" ", "-")
                for title in re.findall(r"(?m)^#{1,6} +(.+)$", body)
            }

        page = Path("www/index.html")
        site = Website()
        site.feed(page.read_text(encoding="utf-8"))
        anchors[page] = site.ids
        links.extend((page, url) for url in site.links)

        checked = 0
        for source, url in links:
            base = Path() if url.startswith(REPO_URL) else source.parent
            target = urlsplit(url.removeprefix(REPO_URL))
            if target.scheme or target.netloc:
                continue
            with self.subTest(source=str(source), link=url):
                dest = base / unquote(target.path) if target.path else source
                dest = Path(os.path.normpath(dest))
                self.assertTrue(dest.exists(), f"missing {dest}")
                if target.fragment and dest.suffix in (".md", ".html"):
                    self.assertIn(unquote(target.fragment), anchors[dest], f"missing anchor in {dest}")
                checked += 1
        print(f"Checked {checked} local links")

    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.home = Path(temp.name)
        self.config = self.home / ".config/teatime"

    def cli(self, *args):
        return subprocess.check_output(
            [CLIENT, "config", *args], cwd=self.home, text=True, timeout=10,
            env={"HOME": str(self.home), "PATH": "/usr/bin:/bin", "XDG_RUNTIME_DIR": str(self.home)},
        )

    def test_lua_example(self):
        blocks = re.findall(r"(?ms)^```lua\n(.*?)^```$", GUIDE)
        self.assertEqual(len(blocks), 1)
        self.config.mkdir(parents=True)
        (self.config / "init.lua").write_text(blocks[0], encoding="utf-8")
        self.cli("validate")
        config = json.loads(self.cli("show", "--json"))
        self.assertEqual(config["appearance"]["toolbar"], "left")
        self.assertEqual(config["terminal"]["font_size"], 16)
        self.assertEqual(config["remote_hosts"], [{"label": "Dev", "host": "niels@dev.example.com"}])
        rows = json.loads(self.cli("bindings", "--json"))
        self.assertEqual(rows, json.loads(self.cli("list-bindings", "--json")))
        bindings = {row["keys"]: row for row in rows}
        self.assertNotIn("F11", bindings)
        split = bindings["Prefix V"]
        self.assertEqual(split["expanded"], "Ctrl+A V")
        self.assertEqual(split["action"], "pane.split")
        self.assertEqual(split["args"]["direction"], "right")

    def test_import_examples(self):
        for source, dest in [
            ("tmux.conf", ".tmux.conf"),
            ("ghostty.config", ".config/ghostty/config"),
            ("herdr.toml", ".config/herdr/config.toml"),
        ]:
            path = self.home / dest
            path.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(FIXTURES / source, path)

        blocks = re.findall(r"(?ms)^```sh\n(.*?)^```$", GUIDE)
        self.assertEqual(len(blocks), 1)
        lines = blocks[0].strip().splitlines()
        self.assertEqual(len(lines), 3)
        for line, source in zip(lines, ("tmux", "ghostty", "herd")):
            # Only pass migration arguments to the local binary. Never run a shell.
            argv = shlex.split(line)
            self.assertEqual(argv[:4], ["teatime", "config", "migrate", source])
            args = [str(self.home / a[2:]) if a.startswith("~/") else a for a in argv[2:]]
            report = self.cli(*args)
            if source == "tmux":
                self.assertIn("would migrate", report)
            elif source == "ghostty":
                self.assertTrue(json.loads(report)["dry_run"])
            if source != "herd":
                self.assertFalse((self.config / "config.json").exists())
        self.assertTrue((self.config / "config.json").is_file())
        self.assertEqual(json.loads(self.cli("show"))["keybindings"]["prefix"], "Ctrl+Space")


if __name__ == "__main__":
    unittest.main()
