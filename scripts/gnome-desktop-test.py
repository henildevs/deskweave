# SPDX-License-Identifier: GPL-3.0-only
"""Run by gnome-desktop-test.sh, which says what this is. With `window NAME` it is a window to drag and to mark text in,
and with `window NAME FILE...` one to drag these files out of."""
import ctypes
import json
import os
import subprocess
import sys
import threading
import time

import gi
from gi.repository import Gio, GLib

LEFT, RIGHT_ALT, KEY_A = 0x110, 100, 30
WIDTH, HEIGHT = 1280, 720
FAR_HEIGHT = 800
SHELL, REMOTE = "org.gnome.Shell", "org.gnome.Mutter.RemoteDesktop"


def window(name, *paths):
    gi.require_version("Gtk", "4.0")
    from gi.repository import Gdk, GObject, Gtk
    loop = GLib.MainLoop()
    win = Gtk.Window(title=name, default_width=360, default_height=260)
    win.set_titlebar(Gtk.HeaderBar())
    text = Gtk.TextView()
    text.get_buffer().set_text("\n".join(f"line {i} of words" for i in range(200)))
    scrolled = Gtk.ScrolledWindow(child=text, overlay_scrolling=False)
    win.set_child(scrolled)
    say = lambda *what: print(*what, flush=True)
    if paths:
        files = Gdk.FileList.new_from_list([Gio.File.new_for_path(path) for path in paths])
        label = Gtk.Label(label="files")
        win.set_child(label)
        drag = Gtk.DragSource(actions=Gdk.DragAction.COPY | Gdk.DragAction.MOVE)
        drag.connect("prepare", lambda *_: Gdk.ContentProvider.new_for_value(GObject.Value(Gdk.FileList, files)))
        drag.connect("drag-begin", lambda *_: say("begins"))
        drag.connect("drag-end", lambda _source, _drag, delete: say("has to delete them" if delete else "ends"))
        label.add_controller(drag)
    text.get_buffer().connect("mark-set", lambda _b, _at, mark: mark.get_name() == "insert" and say("marked"))
    text.get_buffer().connect("changed", lambda _: say("typed"))
    scrolled.get_vadjustment().connect("value-changed", lambda _: say("scrolled"))
    win.connect("close-request", lambda _: loop.quit())
    win.present()
    loop.run()


if sys.argv[1] == "window":
    window(*sys.argv[2:])
    sys.exit()

BIN, ROUNDS, DIR = sys.argv[1], int(sys.argv[2]), os.environ["TRY_DIR"]
START = time.monotonic()
bus = Gio.bus_get_sync(Gio.BusType.SESSION)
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


def call(name, path, iface, method, sig=None, *args):
    value = GLib.Variant(sig, args) if sig else None
    return bus.call_sync(name, path, iface, method, value, None, 0, 10000, None).unpack()


def js(code):
    """Runs inside GNOME Shell, which was started with --unsafe-mode for that."""
    good, text = call(SHELL, "/org/gnome/Shell", SHELL, "Eval", "(s)", code)
    if not good:
        raise RuntimeError("Eval: " + text)
    return json.loads(text) if text else None


def windows():
    return js("global.get_window_actors().map(a => { const w = a.meta_window, r = w.get_frame_rect();"
              " return [w.title, r.x, r.y, r.width, r.height]; })")


def frame(title):
    return next((w[1:] for w in windows() if w[0] == title), None)


def place(title, x, y):
    js(f"(() => {{ const w = global.get_window_actors().map(a => a.meta_window).find(w => w.title === '{title}');"
       f" w.move_frame(true, {x}, {y}); w.raise(); w.focus(0); return 1; }})()")
    if not comes(lambda: frame(title) == [x, y, 360, 260], 5):
        raise RuntimeError(f"{title} is at {frame(title)}")


class Mouse:
    """The hand of the user."""

    def __init__(self):
        self.path = call(REMOTE, "/org/gnome/Mutter/RemoteDesktop", REMOTE, "CreateSession")[0]
        self.do("Start")
        self.pushing = None

    def do(self, method, sig=None, *args):
        call(REMOTE, self.path, REMOTE + ".Session", method, sig, *args)

    def by(self, dx, dy):
        self.do("NotifyPointerMotionRelative", "(dd)", dx, dy)

    def button(self, down):
        self.do("NotifyPointerButton", "(ib)", LEFT, down)

    def click(self):
        self.button(True)
        self.button(False)

    def where(self):
        return js("global.get_pointer()")[:2]

    def to(self, x, y):
        def there():
            at = self.where()
            dx, dy = x - at[0], y - at[1]
            if abs(dx) < 1 and abs(dy) < 1:
                return True
            self.by(max(-25, min(25, dx)), max(-25, min(25, dy)))
        wait(f"pointer at {x},{y}", there)

    def drag(self, dx, dy):
        """Presses, and moves a little."""
        self.button(True)
        for _ in range(6):
            self.by(dx, dy)
            time.sleep(0.02)

    def push(self):
        """To the right until `rest`, without a pause, as a hand does."""
        stop = threading.Event()

        def work():
            while not stop.wait(0.002):
                self.by(4, 0)
        thread = threading.Thread(target=work, daemon=True)
        thread.start()
        self.pushing = (stop, thread)

    def rest(self):
        if self.pushing:
            self.pushing[0].set()
            self.pushing[1].join()
            self.pushing = None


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

    def key(self, code):
        for down in 1, 0:
            self.xtst.XTestFakeKeyEvent(self.display, code + 8, down, 0)
        self.x.XSync(self.display, 0)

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


def allow(daemon, *args):
    """Allows it, and says yes to what GNOME asks then."""
    known = {w[0] for w in windows()}
    asking = subprocess.Popen([BIN + "/deskweave", *args], stdout=subprocess.DEVNULL,
                              env={k: v for k, v in {**os.environ, **daemon.env}.items() if v is not None})
    asks = lambda: next((w for w in windows() if w[0] not in known and w[3] > 100), None)
    wait("question of GNOME", asks)
    time.sleep(1)  # it is drawn, and takes clicks
    title, x, y, w, _h = asks()
    # The switch "Allow", then the button "Share" at the top.
    for place in (x + w - 80, y + (157 if "Remote" in title else 123)), (x + w - 40, y + 24):
        mouse.to(*place)
        mouse.click()
        time.sleep(0.4)  # the switch moves, and the button is grey until then
    wait("end of the question", lambda: frame(title) is None)
    asking.wait(30)


def driving(name="A"):
    return lines(name, "kvm: driving") > lines(name, "the pointer is back")


def go_home():
    mouse.rest()
    if driving():
        for down in (True, False, True, False):
            mouse.do("NotifyKeyboardKeycode", "(ub)", RIGHT_ALT, down)
            time.sleep(0.03)
        wait("way back", lambda: not driving())


def bare():
    mouse.to(1200, 650)
    time.sleep(0.6)  # the time after which a new push begins
    since = time.monotonic()
    mouse.push()
    crossed = comes(driving, 3)
    took = time.monotonic() - since
    go_home()
    return crossed, took


def hold_window():
    place("window", 500, 300)
    mouse.to(620, 316)
    mouse.drag(10, 5)


def hold_text():
    place("window", 500, 300)
    mouse.to(700, 500)
    mouse.click()  # nothing is marked: a press on marked text would drag it
    time.sleep(0.5)  # no double click
    mouse.to(560, 380)
    mouse.drag(10, 5)


def hold_dragged_text():
    """GNOME itself says that this is held. The others are known from the strip."""
    hold_text()
    mouse.button(False)
    time.sleep(0.5)
    mouse.to(540, 405)
    mouse.drag(10, 5)


def hold_scroll_bar():
    place("window", 500, 300)
    mouse.to(853, 362)
    mouse.drag(0, 5)


def hold_files():
    place("files", 500, 300)
    mouse.to(680, 440)
    begins = lines("files", "begins")
    mouse.drag(8, 0)
    wait("drag", lambda: lines("files", "begins") > begins)


def files_cross(paths):
    there = [f"{DIR}/Downloads/{os.path.basename(path)}" for path in paths]
    ends = lines("files", "ends")
    hold_files()
    since = time.monotonic()
    mouse.push()
    crossed = comes(driving, 3)
    took = time.monotonic() - since
    mouse.rest()
    check("files cross", crossed and lines("files", "ends") > ends, f"after {took:.2f} s, and are not dragged here any more")
    check("nothing arrives before the button is let go", not any(map(os.path.exists, there)))
    mouse.button(False)
    check("they arrive", comes(lambda: all(map(os.path.exists, there)), 10))
    for path in filter(os.path.exists, there):
        os.remove(path)
    go_home()
    check("they are still here", all(map(os.path.exists, paths)) and not lines("files", "has to delete"))
    check("a file is let go", not still_held())


def still_held():
    """No button is held. Does something still follow the pointer?"""
    mouse.to(700, 500)
    before = frame("window"), lines("window", "marked"), lines("window", "scrolled")
    mouse.to(600, 420)
    time.sleep(0.1)
    after = frame("window"), lines("window", "marked"), lines("window", "scrolled")
    if before != after:
        log(before, after)
    return before != after


def both_mice(far):
    """The pointer of B is here, and stays while its mouse rests. Then the hand here pushes towards B."""
    def visit():
        mouse.to(700, 500)
        time.sleep(1.1)  # nobody comes in for a second after a hand here ended it
        left = far.where() * HEIGHT
        far.push(-20, lambda: driving("B"))
        wait("answer", lambda: lines("A", "kvm: entered route") > entered)
        # It may have moved on along x.
        check("it comes in where it left", comes(lambda: abs(mouse.where()[1] - left) < 9, 2), mouse.where())
        at = mouse.where()
        far.by(-40, 0)
        wait("its motion here", lambda: mouse.where() != at)

    entered = lines("A", "kvm: entered route")
    backs, hands = lines("A", "went back through the edge"), lines("A", "pushed against the edge")
    visit()
    place("window", 500, 300)
    typed = lines("window", "typed")
    far.key(KEY_A)
    check("its keyboard types here", comes(lambda: lines("window", "typed") > typed, 3))
    far.push(20, lambda: not driving("B"))
    check("its own mouse leads it back", lines("A", "went back through the edge") > backs and not driving())
    check("and that is no push of a hand here", lines("A", "pushed against the edge") == hands)

    entered = lines("A", "kvm: entered route")
    visit()
    mouse.to(WIDTH - 200, 500)
    time.sleep(0.6)
    since = time.monotonic()
    mouse.push()
    crossed = comes(driving, 3)
    took = time.monotonic() - since
    check("a hand here leads the pointer away", crossed and comes(lambda: not driving("B"), 5), f"after {took:.2f} s")
    go_home()

    entered = lines("A", "kvm: entered route")
    visit()
    hold_window()
    mouse.push()
    wait("edge", lambda: mouse.where()[0] >= WIDTH - 3)
    crossed = comes(driving, 0.7)
    mouse.rest()
    mouse.button(False)
    time.sleep(0.3)
    check("a window stays here meanwhile", not crossed and driving("B"))
    check("and is let go", not still_held())
    far.push(20, lambda: not driving("B"))


def height(far, y, down):
    """The pointer comes in at B where it left, goes on there, and comes home where it left B."""
    here = lambda: mouse.where()[1] / (HEIGHT - 1)
    mouse.to(1200, y)
    time.sleep(0.6)
    mouse.push()
    crossed = comes(driving, 3)
    mouse.rest()
    left = here()
    check("it comes in at B where it left", crossed and comes(lambda: abs(far.where() - left) < 0.01, 2), f"{left:.3f} {far.where():.3f}")
    time.sleep(0.6)  # the edge back is closed for a moment after the pointer came
    for _ in range(10):
        mouse.by(1, down / 10)
        time.sleep(0.01)
    wait("motion at B", lambda: abs(far.where() - left) > 0.1)
    time.sleep(0.1)
    end = time.monotonic() + 5
    while driving() and time.monotonic() < end:
        left = far.where()
        mouse.by(-4, 0)
        time.sleep(0.004)
    check("and comes home where it left B", not driving() and comes(lambda: abs(here() - left) < 0.01, 2), f"{left:.3f} {here():.3f}")


def main():
    global mouse
    start("shell", ["gnome-shell", "--headless", "--wayland", "--unsafe-mode", "--virtual-monitor", f"{WIDTH}x{HEIGHT}",
                    "--wayland-display", "wayland-try"])
    owned = lambda name: call("org.freedesktop.DBus", "/", "org.freedesktop.DBus", "NameHasOwner", "(s)", name)[0]
    wait("GNOME Shell", lambda: owned(SHELL) and owned("org.gnome.Mutter.InputCapture") and owned(REMOTE), 60)

    def is_up():
        try:
            return js("!Main.layoutManager._startingUp")
        except (GLib.Error, RuntimeError):
            return False  # it has its name before it can answer
    wait("end of its start", is_up, 60)
    version = call(SHELL, "/org/gnome/Shell", "org.freedesktop.DBus.Properties", "Get", "(ss)", SHELL, "ShellVersion")
    log("GNOME Shell", version[0])
    for key in "enable-hot-corners", "enable-animations":
        subprocess.run(["gsettings", "set", "org.gnome.desktop.interface", key, "false"], check=True)
    # A window that is let go at the edge would fill half of the screen.
    subprocess.run(["gsettings", "set", "org.gnome.mutter", "edge-tiling", "false"], check=True)
    js("Main.overview.hide(); 1")
    wait("desktop", lambda: not js("Main.overview.visible"))
    env = {name: js(f"imports.gi.GLib.getenv('{name}')") or "" for name in ("DISPLAY", "XAUTHORITY")}
    env["WAYLAND_DISPLAY"] = "wayland-try"
    subprocess.run(["dbus-update-activation-environment", "XDG_CURRENT_DESKTOP=GNOME", "XDG_SESSION_TYPE=wayland",
                    *(f"{k}={v}" for k, v in env.items())], check=True)
    # XWayland runs only while a program uses it. The clipboard does that in a real session, and is off here.
    start("x11", [sys.executable, __file__, "window", "x11"], **env, GDK_BACKEND="x11")
    start("window", [sys.executable, __file__, "window", "window"], **env, GDK_BACKEND="wayland")
    files = [f"{DIR}/file {i}.txt" for i in range(100)]
    for path in files:
        with open(path, "w") as f:
            f.write(path)
    start("files", [sys.executable, __file__, "window", "files", *files], **env, GDK_BACKEND="wayland")
    wait("windows", lambda: frame("window") and frame("x11") and frame("files"), 40)
    mouse = Mouse()

    start("xvfb", ["Xvfb", ":77", "-screen", "0", f"1280x{FAR_HEIGHT}x24", "-nolisten", "tcp"])
    wait("Xvfb", lambda: os.path.exists("/tmp/.X11-unix/X77"))
    a = Daemon("A", 1826, **env)
    b = Daemon("B", 1827, DISPLAY=":77", WAYLAND_DISPLAY=None, XDG_SESSION_TYPE="x11")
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
    b.cli("allow", id_a, "be-controlled")
    b.cli("allow", id_a, "files")
    a.cli("allow", id_b, "drag")
    b.cli("kvm", "place", id_a, "left")
    a.cli("kvm", "place", id_b, "right")
    allow(a, "allow", id_b, "be-controlled")
    allow(a, "allow", id_b, "control")
    wait("second link", linked)

    for _ in range(ROUNDS):
        crossed, took = bare()
        check("the bare pointer crosses", crossed, f"after {took:.2f} s")
    for _ in range(ROUNDS):
        files_cross(files)
    for name, hold in ("a window", hold_window), ("marked text", hold_text), ("a scroll bar", hold_scroll_bar), \
            ("dragged text", hold_dragged_text):
        for _ in range(ROUNDS):
            hold()
            mouse.push()
            wait("edge", lambda: mouse.where()[0] >= WIDTH - 3)
            crossed = comes(driving, 0.7)  # the bare pointer needs 0.2 s
            mouse.rest()
            mouse.button(False)
            time.sleep(0.3)  # a hand does not jump away in the same moment either
            check(f"{name} stays at home", not crossed)
            go_home()
            check(f"{name} is let go", not still_held())
    b.cli("allow", id_a, "control")
    wait("third link", linked)
    far = FarMouse(":77")
    for y, down in (90, 200), (650, -200):
        height(far, y, down)
    for _ in range(ROUNDS):
        both_mice(far)
    crossed, took = bare()
    check("the bare pointer still crosses", crossed, f"after {took:.2f} s")
    a.process.terminate()
    a.process.wait(10)
    a.start()
    allowed = lambda: "backend libei" in a.cli("kvm")
    check("GNOME does not ask again who may control this computer", comes(allowed, 10))
    check("the strip was not given up", not lines("A", "does not say whether a window"))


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
