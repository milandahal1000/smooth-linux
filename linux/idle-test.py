#!/usr/bin/env python3
"""Measure Smooth's Rust process with an idle simulated GNOME peer on one display."""

import json
import os
from pathlib import Path
import select
import socket
import subprocess
import sys
import tempfile
import time


def sample(pid):
    proc = Path("/proc") / str(pid)
    fields = (proc / "stat").read_text().rsplit(")", 1)[1].split()
    cpu = (int(fields[11]) + int(fields[12])) / os.sysconf("SC_CLK_TCK")
    rss = int((proc / "statm").read_text().split()[1]) * os.sysconf("SC_PAGE_SIZE")
    return time.monotonic(), cpu, rss / 2**20


def listen(sock, duration):
    # Keep consuming scenes so the output buffer never throttles the renderer.
    deadline = time.monotonic() + duration
    while (left := deadline - time.monotonic()) > 0:
        if select.select([sock], [], [], left)[0] and not sock.recv(65536):
            raise ConnectionError("Smooth disconnected during idle measurement")


def measure(exe, root):
    # Keep ordinary polling enabled. No host display, session or hardware services.
    env = dict(PATH=os.environ["PATH"], HOME=root, XDG_RUNTIME_DIR=root, SMOOTH_HOME=f"{root}/state",
               XDG_CACHE_HOME=f"{root}/cache", XDG_CONFIG_HOME=f"{root}/config", XDG_DATA_HOME=f"{root}/data",
               GSETTINGS_BACKEND="memory", GIO_USE_VFS="local", LANG="C.UTF-8",
               DBUS_SYSTEM_BUS_ADDRESS=f"unix:path={root}/no-system", PULSE_SERVER=f"unix:{root}/no-audio")
    argv = ["dbus-run-session", "sh", "-c", 'echo $$; exec "$1" --try', "smooth", exe]
    start = time.monotonic()
    with subprocess.Popen(argv, env=env, stdout=subprocess.PIPE) as child:
        pid = int(child.stdout.readline())
        with socket.socket(socket.AF_UNIX) as sock:
            sock.settimeout(8)
            try:
                for _ in range(500):
                    try:
                        sock.connect(f"{root}/smooth-linux/control.sock")
                        break
                    except (ConnectionRefusedError, FileNotFoundError):
                        time.sleep(0.01)
                else:
                    raise TimeoutError("Smooth did not create its socket")
                screen = dict(x=0, y=0, w=1920, h=1080, scale=1, primary=True)
                hello = dict(type="hello", version=1, monitors=[screen], windows=[], animations=True)
                sock.sendall(json.dumps(hello).encode() + b"\n")
                with sock.makefile("rb") as stream:
                    while json.loads(stream.readline())["type"] != "scene":
                        pass
                    first = time.monotonic() - start
                    listen(sock, 12)  # Let wallpaper and icon decoding settle.
                    t0, cpu0, _ = sample(pid)
                    listen(sock, 12)
                    t1, cpu1, rss = sample(pid)
                    cpu = 100 * (cpu1 - cpu0) / (t1 - t0)
                    print(f"{exe} 1920x1080 preview, Rust process only")
                    print(f"CPU time through 12s warm-up {cpu0:.2f}s")
                    print(f"First scene including bus startup {first*1000:.0f} ms, RSS {rss:.1f} MiB, "
                          f"idle CPU {cpu:.2f}% of one core over {t1-t0:.1f}s")
            finally:
                subprocess.run([exe, "--quit"], env=env, timeout=5, check=True)
                child.wait(timeout=5)


if __name__ == "__main__":
    binary = Path(sys.argv[1] if len(sys.argv) > 1 else "target/release/smooth").resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="smooth-idle-", dir="/tmp") as home:
        measure(binary, home)
