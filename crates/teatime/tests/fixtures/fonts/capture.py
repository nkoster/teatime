"""Opt-in X11 framebuffer test. Run from the repository root after cargo build --workspace."""

import hashlib
import json
import os
from pathlib import Path
import shlex
import subprocess
import tempfile
import time

from PIL import Image
from Xlib import X, Xatom, display, error


HERE = Path(__file__).parent
REFERENCE = json.loads((HERE / "terminator.json").read_text())
BIN = Path(os.environ.get("CARGO_TARGET_DIR", "target")) / "debug"


def capture(client, size, padding):
    connection = display.Display()
    root = connection.screen().root
    clients = connection.intern_atom("_NET_CLIENT_LIST")
    pid = connection.intern_atom("_NET_WM_PID")
    window = None
    previous = None
    deadline = time.monotonic() + 10
    try:
        while time.monotonic() < deadline:
            if client.poll() is not None:
                raise RuntimeError("GUI exited before capture")
            time.sleep(0.1)
            if window is None:
                listing = root.get_full_property(clients, Xatom.WINDOW)
                windows = ([connection.create_resource_object("window", w) for w in listing.value]
                           if listing else root.query_tree().children)
                for candidate in windows:
                    try:
                        owner = candidate.get_full_property(pid, Xatom.CARDINAL)
                    except error.BadWindow:
                        continue
                    if owner and owner.value[0] == client.pid:
                        window = candidate
                        break
                continue
            if window.get_attributes().map_state != X.IsViewable:
                continue
            # Wait for the shell's black background and two identical frames.
            # The expected pixels are only consulted after capture.
            frame = window.get_image(padding, padding, *size, X.ZPixmap, 0xffffffff)
            actual = Image.frombytes("RGB", size, frame.data, "raw", "BGRX")
            if actual.getpixel((0, 0)) == (0, 0, 0) and actual.getbbox():
                if frame.data == previous:
                    return actual
                previous = frame.data
    finally:
        connection.close()
    raise RuntimeError("No stable, visible Teatime row found within 10 seconds")


def stop(process):
    process.terminate()
    try:
        process.wait(timeout=5)
    except subprocess.TimeoutExpired:
        process.kill()
        process.wait()


def run(work, font, size, *, scale=1, mode="freetype-rgb", opacity=1, theme="dark",
        text=REFERENCE["text"]):
    shell = work / "row"
    shell.write_text(
        "#!/bin/sh\nprintf '\\033[?25l\\033[38;2;170;170;170;48;2;0;0;0m%s  ' "
        + shlex.quote(text) + "\nexec sleep 30\n"
    )
    shell.chmod(0o700)
    env = dict(os.environ, SHELL=str(shell), XDG_CONFIG_HOME=str(work),
               XDG_STATE_HOME=str(work), XDG_RUNTIME_DIR=str(work), XDG_CACHE_HOME=str(work),
               WINIT_X11_SCALE_FACTOR=str(scale), TEATIME_TEXT_RENDERER=mode,
               TEATIME_TEXT_GAMMA="1")
    env.pop("WAYLAND_DISPLAY", None)
    (work / "teatime").mkdir()
    (work / "teatime/config.json").write_text(json.dumps({
        "appearance": {"toolbar": "below", "padding": 8, "interface": "glass" if opacity < 1 else "classic",
                       "terminal_scheme": theme, "opacity": opacity},
        "terminal": {"font_file": str(font), "font_size": 14 * 96 / 72, "line_height": 1.23}
    }))
    socket = work / "server.sock"
    daemon = subprocess.Popen([BIN / "teatimed", "--foreground", "--socket", socket], env=env)
    try:
        deadline = time.monotonic() + 5
        while not socket.exists():
            if daemon.poll() is not None or time.monotonic() > deadline:
                raise RuntimeError("Private server failed to start")
            time.sleep(0.01)
        client = subprocess.Popen([BIN / "teatime", "--socket", socket, "gui"], env=env)
        try:
            return capture(client, size, round(8 * scale))
        finally:
            stop(client)
    finally:
        stop(daemon)


if __name__ == "__main__":
    font = Path(os.environ["TEATIME_REFERENCE_FONT"]).resolve()
    if hashlib.sha256(font.read_bytes()).hexdigest() != REFERENCE["font"]["sha256"]:
        raise ValueError("Reference font checksum mismatch")
    expected = Image.open(HERE / "terminator.png").convert("RGB")
    with tempfile.TemporaryDirectory(prefix="tt-font-") as directory:
        actual = run(Path(directory), font, expected.size)
    if "TEATIME_CAPTURE_PNG" in os.environ:
        actual.save(os.environ["TEATIME_CAPTURE_PNG"])
    differences = sum(a != b for a, b in zip(actual.tobytes(), expected.tobytes()))
    print(f"{differences} differing channels out of {len(expected.tobytes())}")
    if differences:
        raise SystemExit(1)
