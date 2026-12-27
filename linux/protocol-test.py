#!/usr/bin/env python3
"""Exercise the actual Linux executable with a simulated GNOME peer, without a display."""

from contextlib import contextmanager
import json
import math
import os
from pathlib import Path
import socket
import struct
import subprocess
import sys
import tempfile
import time


SCREENS = [
    dict(x=-1280, y=0, w=1280, h=800, scale=1.25),
    dict(x=0, y=0, w=1536, h=864, scale=1.5, primary=True),
]
WINDOWS = [
    dict(id=17, app="a.desktop", title="Apples", focused=True, monitor=0),
    dict(id=23, app="b.desktop", title="Oranges", focused=False, monitor=1),
]


class Peer:
    def __init__(self, stream):
        self.stream = stream
        self.layers = {}
        self.send("hello", version=1, monitors=SCREENS, windows=WINDOWS, animations=False)
        self.scene()

    def send(self, event, **fields):
        self.stream.write(json.dumps(dict(type=event, **fields)).encode() + b"\n")

    def receive(self, kind):
        until = time.monotonic() + 6
        while time.monotonic() < until:
            line = self.stream.readline()
            assert line, f"Disconnected waiting for {kind}"
            event = json.loads(line)
            if event["type"] == kind:
                return event
            if event["type"] == "ping":
                self.send("pong")
        raise TimeoutError(f"No {kind} received")

    def scene(self):
        scene = self.receive("scene")
        # SMOOTH_TEST must keep focus, session shortcuts and private sources untouched.
        for k in ("replace", "shortcuts", "keyboard", "notifications", "clipboard", "animations"):
            assert not scene[k], (k, scene[k])
        self.layers = {layer["id"]: layer for layer in scene["layers"]}
        return scene

    def click(self, layer, name):
        self.wait_for_button(layer, name)
        panel = self.layers[layer]
        spots = {s["label"]: s for s in panel["spots"]}
        assert name in spots, (name, list(spots))
        hit = spots[name]
        x = panel["x"] + hit["x"] + hit["w"] / 2
        y = panel["y"] + hit["y"] + hit["h"] / 2
        for kind in ("down", "up"):
            self.send("pointer", kind=kind, button=1, x=x, y=y)
            self.scene()

    def wait_for(self, condition, message):
        # Clock and timer ticks can also produce scenes, even between down
        # and up. Wait for the expected state, not a fixed number of frames.
        deadline = time.monotonic() + 6
        while time.monotonic() < deadline:
            if condition():
                return
            self.scene()
        raise AssertionError(message)

    def wait_for_button(self, layer, name, visible=True):
        def found():
            return layer in self.layers and any(s["label"] == name for s in self.layers[layer]["spots"]) == visible
        self.wait_for(found, f"{layer}: expected {name} visible={visible}")

    def key(self, key, text=""):
        self.send("key", key=key, text=text, pressed=True)
        self.scene()


@contextmanager
def shell(exe, root):
    path = root / "smooth-linux" / "control.sock"
    child = subprocess.Popen([exe])
    try:
        with socket.socket(socket.AF_UNIX) as sock:
            sock.settimeout(6)
            for _ in range(300):
                try:
                    sock.connect(str(path))
                    break
                except (FileNotFoundError, ConnectionRefusedError):
                    assert child.poll() is None, "Smooth exited during startup"
                    time.sleep(0.02)
            else:
                raise TimeoutError("No Smooth socket")
            with sock.makefile("rwb", buffering=0) as stream:
                peer = Peer(stream)
                yield peer
                subprocess.run([exe, "--quit"], check=True, timeout=5)
                peer.receive("restore")
                assert child.wait(timeout=5) == 0
        assert not path.exists()
        assert not list(path.parent.glob("layer-*.png"))
    finally:
        if child.poll() is None:
            child.kill()
            child.wait()


def exercise(exe, root):
    data = root / "state"
    with shell(exe, root) as peer:
        for i, screen in enumerate(SCREENS):
            pill = peer.layers[f"{i}-Pill"]
            assert screen["x"] <= pill["x"] <= screen["x"] + screen["w"] - pill["w"]
            assert screen["h"] - 80 < pill["y"] < screen["h"] - pill["h"]
            with open(pill["path"], "rb") as png:
                header = png.read(24)
            assert header.startswith(b"\x89PNG\r\n\x1a\n")
            dimensions = struct.unpack(">II", header[16:])
            assert dimensions == tuple(math.ceil(pill[k] * screen["scale"]) for k in ("w", "h"))

        # Preview alongside another panel must stay inside the work area.
        peer.send("hello", version=1, monitors=[dict(m, conflict=True, bottom=48) for m in SCREENS],
                  windows=WINDOWS, animations=False)
        def inside_work_area():
            for i, screen in enumerate(SCREENS):
                pill = peer.layers[f"{i}-Pill"]
                if pill["y"] + pill["h"] > screen["h"] - 48:
                    return False
            return True
        peer.wait_for(inside_work_area, "Preview overlapped a reserved panel")
        peer.send("shortcut", key="switcher", monitor=0)
        peer.wait_for(lambda: "0-panel" in peer.layers, "Missing switcher on first monitor")
        assert {p["window"] for p in peer.layers.values() if "window" in p} == {17, 23}
        peer.key("o", "o")
        peer.wait_for(lambda: [p["window"] for p in peer.layers.values() if "window" in p] == [23],
                      "Switcher did not filter the windows")
        peer.send("key", key="Alt_L", pressed=False)
        assert peer.receive("window") == dict(type="window", id=23, action="focus")
        peer.scene()
        assert "0-panel" not in peer.layers
        peer.send("shortcut", key="switcher", monitor=1)
        peer.scene()
        peer.send("key", key="Delete", pressed=True)
        assert peer.receive("window") == dict(type="window", id=23, action="close")
        peer.scene()
        peer.key("Escape")

        peer.click("1-Pill", "Home")
        peer.click("1-Pill", "To do")
        peer.click("1-Pill", "Add a to-do")
        peer.key("Paste", "test\ntask")
        peer.send("key", key="a", ctrl=True, pressed=True)
        peer.scene()
        peer.send("key", key="x", ctrl=True, pressed=True)
        assert peer.receive("clipboard")["text"] == "test task"
        peer.scene()
        peer.key("Paste", "test task")
        peer.key("Return")
        peer.click("1-Pill", "test task")
        peer.wait_for(lambda: json.loads((data / "todos.json").read_text())[0]["done"], "Task did not persist")
        assert (data / "todos.json").stat().st_mode & 0o077 == 0
        peer.click("1-Pill", "Settings")
        peer.click("1-panel", "Bar")
        peer.click("1-panel", "Top")
        peer.key("Escape")
        peer.wait_for(lambda: "1-panel" not in peer.layers and peer.layers["1-Pill"]["y"] < 30,
                      "Settings did not close on the top bar")
        peer.click("1-Pill", "Home")
        peer.click("1-Pill", "Timer 5 min")
        peer.wait_for_button("1-Pill", "Timer 5 min", visible=False)
        peer.click("1-Pill", "Home")
        # Both the bar and Home offer Pause and Resume at different
        # coordinates. End is unique to the expanded Home panel.
        peer.wait_for_button("1-Pill", "End")
        peer.click("1-Pill", "Pause")
        peer.wait_for_button("1-Pill", "Resume")
        timer = json.loads((data / "timer.json").read_text())
        assert timer["total"] == 300 and timer["paused"], timer

    with shell(exe, root) as peer:
        assert all(0 < peer.layers[f"{i}-Pill"]["y"] < 30 for i in range(2))
        peer.click("1-Pill", "Home")
        peer.wait_for_button("1-Pill", "End")
        peer.click("1-Pill", "Resume")
        peer.wait_for_button("1-Pill", "Pause")
        peer.click("1-Pill", "End")
        peer.wait_for_button("1-Pill", "End", visible=False)
        assert not (data / "timer.json").exists()
        assert not (data / "stash/stash.json").exists()
    for selection, target in [("0", 0), ("9", 1)]:
        os.environ["SMOOTH_SCREEN"] = selection
        with shell(exe, root) as peer:
            assert {layer["monitor"] for layer in peer.layers.values()} == {target}
            peer.send("shortcut", key="switcher", monitor=1 - target)
            peer.wait_for(lambda: f"{target}-panel" in peer.layers, "Shortcut opened on a hidden monitor")
    print("SMOOTH_OK fractional displays, monitor selection, window actions, to-do, settings, timer restart, cleanup")


if __name__ == "__main__":
    binary = Path(sys.argv[1] if len(sys.argv) > 1 else "target/debug/smooth").resolve(strict=True)
    if sys.argv[2:] == ["--private-bus"]:
        home = os.environ["XDG_RUNTIME_DIR"]
        if not (home.startswith("/tmp/smooth-test-") and home == os.environ["HOME"]
                and os.environ.get("SMOOTH_TEST") == "1" and os.environ.get("SMOOTH_HOME") == home + "/state"):
            raise SystemExit("Run this test without --private-bus to create a private profile")
        exercise(binary, Path(home))
    else:
        with tempfile.TemporaryDirectory(prefix="smooth-test-", dir="/tmp") as home:
            env = dict(PATH=os.environ["PATH"], HOME=home, XDG_RUNTIME_DIR=home, XDG_DATA_HOME=f"{home}/data",
                       XDG_CACHE_HOME=f"{home}/cache", XDG_CONFIG_HOME=f"{home}/config", XDG_STATE_HOME=f"{home}/state",
                       SMOOTH_HOME=f"{home}/state", SMOOTH_TEST="1", GIO_USE_VFS="local", GSETTINGS_BACKEND="memory", LANG="C.UTF-8")
            subprocess.run(["dbus-run-session", sys.executable, __file__, binary, "--private-bus"], env=env, check=True, timeout=90)
