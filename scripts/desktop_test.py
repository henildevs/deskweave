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
                        DESKWEAVE_LOG="debug", DESKWEAVE_DISCOVERY_TARGETS="", DESKWEAVE_TEST_MODE="1", DESKWEAVE_TEST_NETWORK="1",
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
    # A shows the number while this runs, and B types it.
    shows = start(a.name + "-number", [BIN + "/deskweave", "number", "show"], **a.env)

    def number():
        said = open(f"{DIR}/{a.name}-number.log", errors="replace").read().splitlines()
        return next((line.split()[1] for line in said if line.startswith("number ")), None)
    b.cli("number", id_a, wait("the number", number))
    wait("pair", lambda: a.peer("paired") and b.peer("paired"))
    shows.wait(10)

    def linked():
        """Pairing ends the link, and a real computer is found again by itself. Here nothing is searched."""
        if a.peer("connected") and b.peer("connected"):
            return True
        time.sleep(0.6)  # one address may call once in half a second
        a.cli("connect", f"127.0.0.1:{b.port}")
    return id_a, id_b, linked


def far_screen():
    start("xvfb", ["Xvfb", ":77", "-screen", "0", f"1280x{FAR_HEIGHT}x24", "-nolisten", "tcp"])
    wait("Xvfb", lambda: os.path.exists("/tmp/.X11-unix/X77"))
    return dict(DISPLAY=":77", WAYLAND_DISPLAY=None, XDG_SESSION_TYPE="x11")


def driving(name="A"):
    return lines(name, "kvm: driving") > lines(name, "the pointer is back")


def has_it_back(name="A"):
    """Whether the desktop has the pointer back, too. Weave says first that it is back, and asks for it then: where it was
    moved in between does not count."""
    said = open(f"{DIR}/{name}.log", errors="replace").read()
    return said.rfind("the desktop has the input back") > said.rfind("the pointer is back")


def takes_back(far, hand):
    """The mouse here has this computer back while the other one never rests. `hand` moves it."""
    began = time.monotonic()
    while driving("B") and time.monotonic() < began + 5:
        far.by(random.choice((-3, 3)), random.choice((-3, 3)))
        hand(9, 0)
    took = time.monotonic() - began
    check("a hand here has it back while the other mouse trembles", not driving("B") and took < 2, f"after {took:.2f} s")


def edge_program():
    """Fills the screen, and says what it gets."""
    import gi
    gi.require_version("Gtk", "4.0")
    from gi.repository import Gdk, GLib, Gtk
    names = {Gdk.EventType.BUTTON_PRESS: "press", Gdk.EventType.BUTTON_RELEASE: "release", Gdk.EventType.SCROLL: "scroll",
             Gdk.EventType.KEY_PRESS: "key", Gdk.EventType.KEY_RELEASE: "up"}
    say = lambda what: what and print("got", what, flush=True)
    window = Gtk.Window(title="edge")
    # The one of GTK is not everywhere as far as the edge.
    close = Gtk.Button(label="close", halign=Gtk.Align.END, hexpand=True)
    close.connect("clicked", lambda _: window.close())
    title = Gtk.Box()
    title.append(close)
    window.set_titlebar(title)

    def told(it, _):
        event = it.get_current_event()
        if event.get_event_type() == Gdk.EventType.BUTTON_PRESS:
            print("height", round(event.get_position()[2]), flush=True)
        say(names.get(event.get_event_type()))
        return False
    all_events = Gtk.EventControllerLegacy(propagation_phase=Gtk.PropagationPhase.CAPTURE)
    all_events.connect("event", told)
    window.add_controller(all_events)
    window.connect("close-request", lambda _: say("closed") or True)
    window.maximize()
    window.present()
    print("shown", flush=True)
    GLib.MainLoop().run()


def used_at_the_edge(hand, width, title, **env):
    """What the user does right after the pointer has touched the edge is for the program there. `title`: how high its title is."""
    def click():
        hand.button(True)
        hand.button(False)

    def twice():
        click()
        time.sleep(0.06)
        click()

    def drag():
        hand.button(True)
        for _ in range(10):
            hand.by(-6, 0)
            time.sleep(0.01)
        hand.button(False)

    def wheel():
        for _ in range(3):
            hand.wheel()
            time.sleep(0.03)

    def typed(*codes, gap=0.03):
        """The next one goes down before the last one is up."""
        for code, last in zip((*codes, None), (None, *codes)):
            for key, down in (code, True), (last, False):
                if key:
                    hand.key(key, down)
                    time.sleep(gap)

    def held_key():
        hand.key(30, True)
        time.sleep(1)  # it repeats
        hand.key(30, False)
        for _ in range(10):
            hand.by(-6, 0)
            time.sleep(0.02)
        click()

    def held_button():
        """The mouse goes on moving for longer than the edge may hold a button."""
        hand.button(True)
        for i in range(160):
            hand.by(-6 if i % 2 else 3, 0)
            time.sleep(0.025)
        typed(30)
        hand.button(False)

    def throw():
        """The hand does not stop at the edge at once."""
        for _ in range(40):
            hand.by(10, 0)
            time.sleep(0.004)
        time.sleep(0.02)
        click()

    def got(word="got "):
        said = open(f"{DIR}/edge.log", errors="replace").read().splitlines()
        return [line[len(word):] for line in said if line.startswith(word)]
    program = start("edge", [sys.executable, os.path.abspath(__file__), BIN], **env)
    wait("program", lambda: lines("edge", "shown"))
    time.sleep(2)
    is_all = lambda want: lambda now: now == want
    for what, after, y, do, is_right in (
            ("a click", 0.1, 400, click, is_all("press release")),
            ("a later click", 0.3, 400, click, is_all("press release")),
            ("a double click", 0.1, 400, twice, is_all("press release press release")),
            ("the wheel", 0.1, 400, wheel, is_all("scroll scroll scroll")),
            ("what is typed", 0.1, 400, lambda: [typed(key) for key in (30, 31, 32)], is_all("key up key up key up")),
            ("a drag that begins there", 0.1, 400, drag, is_all("press release")),
            ("the button that closes it", 0.1, title, click, is_all("press release closed")),
            ("a throw at the button that closes it", 0, title, throw, is_all("press release closed")),
            # What comes at once ends the push, and is lost, but not what comes then. To end it can
            # take a busy computer more than the 30 ms to the second key.
            ("fast typing during a push", 0.005, 400, lambda: typed(*range(30, 38)), lambda now: now.count("key") >= 6),
            ("a click after a held key", 0.005, 400, held_key, lambda now: now.endswith("press release")),
            ("what is typed with a button held", 0.005, 400, held_button, lambda now: "key up" in now)):
        bad = []
        for _ in range(3):
            hand.to(width - 301, y)
            before = len(got())
            click()  # so high is this place for the program, which may begin below a panel
            wait("click away from the edge", lambda: got()[before:] == ["press", "release"])
            time.sleep(0.7)  # the time after which a new push begins
            before, height = len(got()), int(got("height ")[-1])
            presses = len(got("height "))
            for _ in range(34):  # 40 pixels against the edge, which is no push yet
                hand.by(10, 0)
                time.sleep(0.004)
            time.sleep(after)
            do()
            now = lambda: " ".join(got()[before:])
            comes(lambda: is_right(now()), 1)
            time.sleep(0.05)
            # The hand never moves up or down.
            heights = [int(at) for at in got("height ")[presses:]]
            if not is_right(now()) or driving() or any(abs(at - height) > 2 for at in heights):
                bad.append((now(), height, heights))
        check(f"{what} at the edge reaches the program", not bad, bad or "")
    program.kill()
    program.wait()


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


if __name__ == "__main__":
    edge_program()
