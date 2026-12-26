# SPDX-License-Identifier: GPL-3.0-only
"""What the tests on a real GNOME and a real KDE share: two daemons, and the other computer, which is an X server without
a screen. Both scripts are started with the folder of the programs, and with TRY_DIR."""
import ctypes
import json
import os
import random
import subprocess
import sys
import time

BIN, DIR = sys.argv[1], os.environ["TRY_DIR"]
FAR_HEIGHT = 800
START = time.monotonic()
started, failed = [], []


def log(*words):
    print(f"{time.monotonic() - START:6.1f}", *words, flush=True)


def check(what, good, more=""):
    log("ok  " if good else "FAIL", what, more)
    if not good:
        failed.append(what)


def start(name, argv, **env):
    out = open(f"{DIR}/{name}.log", "ab")
    env = {k: v for k, v in {**os.environ, **env}.items() if v is not None}
    started.append(subprocess.Popen(argv, stdout=out, stderr=out, env=env))
    return started[-1]


def lines(name, text):
    return open(f"{DIR}/{name}.log", errors="replace").read().count(text)


def wait(what, condition, limit=20.0):
    end = time.monotonic() + limit
    while time.monotonic() < end:
        if found := condition():
            return found
        time.sleep(0.005)
    raise RuntimeError(f"no {what} within {limit} s")


def comes(condition, limit):
    try:
        return bool(wait("", condition, limit))
    except RuntimeError:
        return False


class FarMouse:
    """The mouse of the other computer, which is an X server without a screen."""

    def __init__(self, display):
        self.x, self.xtst = ctypes.CDLL("libX11.so.6"), ctypes.CDLL("libXtst.so.6")
        self.x.XOpenDisplay.restype = ctypes.c_void_p
        self.display = ctypes.c_void_p(self.x.XOpenDisplay(display.encode()))
        # Without a window that has the keyboard, Weave believes that somebody took it away.
        root = ctypes.c_ulong(self.x.XDefaultRootWindow(self.display))
        window = ctypes.c_ulong(self.x.XCreateSimpleWindow(self.display, root, 0, 0, 100, 100, 0, 0, 0))
        self.x.XMapWindow(self.display, window)
        self.x.XSync(self.display, 0)
        self.x.XSetInputFocus(self.display, window, 1, 0)

    def by(self, dx, dy):
        self.xtst.XTestFakeRelativeMotionEvent(self.display, dx, dy, 0)
        self.x.XSync(self.display, 0)
        time.sleep(0.004)

    def where(self):
        """How high its pointer is, from 0 to 1."""
        at = [ctypes.c_int() for _ in range(5)]
        window = ctypes.c_ulong()
        root = ctypes.c_ulong(self.x.XDefaultRootWindow(self.display))
        found = (window, window, *at)
        self.x.XQueryPointer(self.display, root, *(ctypes.byref(v) for v in found))
        return at[1].value / (FAR_HEIGHT - 1)

    def key(self, code, *downs):
        for down in downs or (1, 0):
            self.xtst.XTestFakeKeyEvent(self.display, code + 8, down, 0)
        self.x.XSync(self.display, 0)

    def holds(self, code):
        """Whether this key is pressed there."""
        keys = ctypes.create_string_buffer(32)
        self.x.XQueryKeymap(self.display, keys)
        return bool(keys.raw[(code + 8) // 8] >> code % 8 & 1)

    def push(self, dx, done):
        end = time.monotonic() + 10
        while not done():
            if time.monotonic() > end:
                raise RuntimeError("the other mouse does not get there")
            self.by(dx, 0)


class Daemon:
    def __init__(self, name, port, **env):
        home = f"{DIR}/{name}"
        os.makedirs(home + "/config")
        os.mkdir(home + "/run", 0o700)
        with open(home + "/config/config.json", "w") as f:
            json.dump({"deviceName": name, "mdns": False, "icon": False}, f)
        self.name, self.port, self.starts = name, port, 0
        self.env = dict(DESKWEAVE_RUNTIME_DIR=home + "/run", DESKWEAVE_CONFIG_DIR=home + "/config",
                        DESKWEAVE_DATA_DIR=home + "/data", DESKWEAVE_TCP_PORT=str(port), DESKWEAVE_UDP_PORT=str(port),
                        DESKWEAVE_LOG="debug", DESKWEAVE_DISCOVERY_TARGETS="", DESKWEAVE_TEST_MODE="1",
                        DESKWEAVE_TEST_NO_CLIPBOARD="1", DESKWEAVE_POLICY_FILE=home + "/no-policy.json", **env)
        self.start()

    def start(self):
        self.starts += 1
        self.process = start(self.name, [BIN + "/deskweaved"], **self.env)
        wait(f"daemon {self.name}", lambda: lines(self.name, "ready socket=") == self.starts)

    def cli(self, *args):
        env = {k: v for k, v in {**os.environ, **self.env}.items() if v is not None}
        done = subprocess.run([BIN + "/deskweave", *args], env=env, capture_output=True, text=True, timeout=30)
        if done.returncode:
            raise RuntimeError(f"{self.name}: {args}: {done.stdout} {done.stderr}")
        return done.stdout

    def peer(self, field):
        devices = json.loads(self.cli("devices", "--json") or "[]")
        return devices[0].get(field) if devices else None


def pair(a, b):
    """Returns the ids of both, and what waits for the link after that."""
    a.cli("connect", f"127.0.0.1:{b.port}")
    wait("link", lambda: a.peer("connected") and b.peer("connected"))
    id_a, id_b = b.peer("device_id") or b.peer("id"), a.peer("device_id") or a.peer("id")
    a.cli("pair", id_b)
    wait("question", lambda: b.peer("pair_state") == "requested_by_peer")
    b.cli("accept", id_a)
    wait("pair", lambda: a.peer("paired") and b.peer("paired"))

    def linked():
        """Pairing ends the link, and a real computer is found again by itself. Here nothing is searched."""
        if a.peer("connected") and b.peer("connected"):
            return True
        a.cli("connect", f"127.0.0.1:{b.port}")
        time.sleep(0.5)
    return id_a, id_b, linked


def far_screen():
    start("xvfb", ["Xvfb", ":77", "-screen", "0", f"1280x{FAR_HEIGHT}x24", "-nolisten", "tcp"])
    wait("Xvfb", lambda: os.path.exists("/tmp/.X11-unix/X77"))
    return dict(DISPLAY=":77", WAYLAND_DISPLAY=None, XDG_SESSION_TYPE="x11")


def driving(name="A"):
    return lines(name, "kvm: driving") > lines(name, "the pointer is back")


def takes_back(far, hand):
    """The mouse here has this computer back while the other one never rests. `hand` moves it."""
    began = time.monotonic()
    while driving("B") and time.monotonic() < began + 5:
        far.by(random.choice((-3, 3)), random.choice((-3, 3)))
        hand(9, 0)
    took = time.monotonic() - began
    check("a hand here has it back while the other mouse trembles", not driving("B") and took < 2, f"after {took:.2f} s")


def run(main):
    try:
        main()
    except Exception as e:
        check(f"{type(e).__name__}: {e}", False)
    finally:
        for p in reversed(started):
            p.terminate()
        for p in reversed(started):
            try:
                p.wait(5)
            except subprocess.TimeoutExpired:
                p.kill()
    log("failed:" if failed else "all good", *failed)
    sys.exit(bool(failed))
