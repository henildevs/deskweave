# SPDX-License-Identifier: GPL-3.0-only
"""Drags on GNOME Shell without a screen: what do the edge, XdndSelection and Escape do?

The hand on the mouse is RemoteDesktop.NotifyPointer*. The capture is Mutter's InputCapture, the
interface behind the portal. Escape comes from a second RemoteDesktop session, through libei.
"""
import ctypes as C
import json
import os
import statistics
import subprocess
import sys
import threading
import time
import traceback

import gi
from gi.repository import Gio, GLib
from Xlib import X, display as xdisplay
from Xlib.protocol import event as xevent

OUT = "/tmp/try/out"
FILE = "/tmp/try/from/drag-me.txt"
HERE = os.path.dirname(os.path.abspath(__file__))
W, H = 1280, 720
LEFT = 0x110
T0 = time.monotonic()
answers = []


def log(*words):
    print("%9.1f" % ((time.monotonic() - T0) * 1000), *words, flush=True)


def answer(key, what, value):
    """One result. `value` is what was seen, not what was hoped for."""
    line = "ANSWER %-4s %-72s %s" % (key, what, value)
    answers.append(line)
    log(line)


# --- libei, only what is needed

ei = C.CDLL("libei.so.1")
for name in ("ei_new_receiver", "ei_new_sender", "ei_get_event", "ei_event_get_seat", "ei_event_get_device",
             "ei_device_ref", "ei_event_unref"):
    getattr(ei, name).restype = C.c_void_p
ei.ei_new_receiver.argtypes = ei.ei_new_sender.argtypes = [C.c_void_p]
ei.ei_configure_name.argtypes = [C.c_void_p, C.c_char_p]
ei.ei_setup_backend_fd.argtypes = [C.c_void_p, C.c_int]
ei.ei_seat_bind_capabilities.argtypes = [C.c_void_p]
for name in ("ei_dispatch", "ei_get_event", "ei_event_get_type", "ei_event_get_seat", "ei_event_get_device",
             "ei_event_unref", "ei_device_ref", "ei_event_button_get_button", "ei_event_button_get_is_press",
             "ei_event_keyboard_get_key", "ei_event_keyboard_get_key_is_press", "ei_event_pointer_get_dx", "ei_now"):
    getattr(ei, name).argtypes = [C.c_void_p]
ei.ei_event_button_get_is_press.restype = ei.ei_event_keyboard_get_key_is_press.restype = C.c_bool
ei.ei_event_pointer_get_dx.restype = C.c_double
ei.ei_now.restype = C.c_uint64
ei.ei_device_has_capability.argtypes = [C.c_void_p, C.c_int]
ei.ei_device_has_capability.restype = C.c_bool
ei.ei_device_start_emulating.argtypes = [C.c_void_p, C.c_uint32]
ei.ei_device_keyboard_key.argtypes = [C.c_void_p, C.c_uint32, C.c_bool]
ei.ei_device_pointer_motion.argtypes = [C.c_void_p, C.c_double, C.c_double]
ei.ei_device_button_button.argtypes = [C.c_void_p, C.c_uint32, C.c_bool]
ei.ei_device_frame.argtypes = [C.c_void_p, C.c_uint64]
POINTER, KEYBOARD, SCROLL, BUTTON = 1, 4, 16, 32


class Ei:
    def __init__(self, fd, sender):
        self.sender = sender
        self.ctx = (ei.ei_new_sender if sender else ei.ei_new_receiver)(None)
        ei.ei_configure_name(self.ctx, b"try")
        assert ei.ei_setup_backend_fd(self.ctx, fd) == 0
        self.keyboard = self.pointer = self.buttons = None
        self.seen = []

    def dispatch(self):
        ei.ei_dispatch(self.ctx)
        while ev := ei.ei_get_event(self.ctx):
            kind = ei.ei_event_get_type(ev)
            if kind == 3:  # seat added
                caps = [KEYBOARD, POINTER, BUTTON] if self.sender else [KEYBOARD, POINTER, BUTTON, SCROLL]  # Mutter wants all three for a pointer
                ei.ei_seat_bind_capabilities(ei.ei_event_get_seat(ev), *[C.c_int(c) for c in caps], C.c_void_p(None))
            elif kind == 8 and self.sender:  # device resumed
                device = ei.ei_event_get_device(ev)
                if ei.ei_device_has_capability(device, KEYBOARD):
                    self.keyboard = ei.ei_device_ref(device)
                    ei.ei_device_start_emulating(self.keyboard, 1)
                elif ei.ei_device_has_capability(device, POINTER):
                    self.pointer = ei.ei_device_ref(device)
                    ei.ei_device_start_emulating(self.pointer, 1)
            elif kind == 300:
                self.seen.append("motion")
            elif kind == 500:
                what = "press" if ei.ei_event_button_get_is_press(ev) else "release"
                self.seen.append(what)
                log("  capture gets: button %#x %s" % (ei.ei_event_button_get_button(ev), what))
            elif kind == 700:
                what = "press" if ei.ei_event_keyboard_get_key_is_press(ev) else "release"
                self.seen.append("key " + what)
                log("  capture gets: key %d %s" % (ei.ei_event_keyboard_get_key(ev), what))
            elif kind == 2:
                log("  libei: disconnected")
            ei.ei_event_unref(ev)

    def click(self, down):
        ei.ei_device_button_button(self.pointer, LEFT, down)
        ei.ei_device_frame(self.pointer, ei.ei_now(self.ctx))
        ei.ei_dispatch(self.ctx)
        log("libei hand: button", "down" if down else "up")

    def step(self, dx):
        ei.ei_device_pointer_motion(self.pointer, dx, 0.0)
        ei.ei_device_frame(self.pointer, ei.ei_now(self.ctx))

    def escape(self):
        for down in (True, False):
            ei.ei_device_keyboard_key(self.keyboard, 1, down)
            ei.ei_device_frame(self.keyboard, ei.ei_now(self.ctx))
        ei.ei_dispatch(self.ctx)


# --- the main loop, by hand

context = GLib.MainContext.default()
eis = []
apps = []


def turn():
    while context.iteration(False):
        pass
    for e in eis:
        e.dispatch()
    for app in apps:
        app.read()


def pump(seconds):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        turn()
        time.sleep(0.001)


def wait(what, condition, timeout=5.0, must=True):
    start = time.monotonic()
    while time.monotonic() < start + timeout:
        turn()
        if condition():
            return True
        time.sleep(0.001)
    if must:
        raise RuntimeError("no " + what)
    return False


class App:
    def __init__(self, name, argv, env):
        self.name, self.lines, self.rest = name, [], b""
        self.err = open("%s/%s.err" % (OUT, name), "w")
        self.p = subprocess.Popen(argv, stdout=subprocess.PIPE, stderr=self.err, env=env)
        os.set_blocking(self.p.stdout.fileno(), False)
        apps.append(self)

    def read(self):
        data = self.p.stdout.read()
        if not data:
            return
        *lines, self.rest = (self.rest + data).split(b"\n")
        for line in lines:
            self.lines.append(line.decode())
            log("  %s says: %s" % (self.name, line.decode()))

    def count(self, start):
        return sum(line.startswith(start) for line in self.lines)


# --- the desktop

shell_log = open(OUT + "/shell.log", "w")
as_unit = []
if os.environ.get("PART") == "no-xwayland":
    keep = ["%s=%s" % (k, os.environ[k]) for k in ("XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS")]
    as_unit = ["env", "-u", "DBUS_SESSION_BUS_ADDRESS", "XDG_RUNTIME_DIR=/run/user/%d" % os.getuid(),
               "systemd-run", "--user", "--scope", "-q", "--", "env"] + keep
shell = subprocess.Popen(
    as_unit + ["gnome-shell", "--headless", "--wayland", "--unsafe-mode", "--virtual-monitor", "%dx%d" % (W, H),
     "--wayland-display", "wayland-try"], stdout=shell_log, stderr=subprocess.STDOUT)
bus = Gio.bus_get_sync(Gio.BusType.SESSION)


def call(name, path, iface, method, sig=None, args=(), fds=False, on=None):
    v = GLib.Variant(sig, args) if sig else None
    if fds:
        res, fdl = (on or bus).call_with_unix_fd_list_sync(name, path, iface, method, v, None, 0, 10000, None, None)
        return fdl.get(res.unpack()[0])
    return (on or bus).call_sync(name, path, iface, method, v, None, 0, 10000, None).unpack()


def js(code):
    ok, text = call("org.gnome.Shell", "/org/gnome/Shell", "org.gnome.Shell", "Eval", "(s)", (code,))
    if not ok:
        raise RuntimeError("Eval: " + text)
    return json.loads(text) if text else None


def owned(name):
    return call("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "NameHasOwner", "(s)",
                (name,))[0]


def shot(name):
    try:
        call("org.gnome.Shell.Screenshot", "/org/gnome/Shell/Screenshot", "org.gnome.Shell.Screenshot",
             "Screenshot", "(bbs)", (True, False, "%s/%s.png" % (OUT, name)))
    except GLib.Error as e:
        log("no picture:", e.message)


def frame(title):
    return js("(() => { const w = global.get_window_actors().map(a => a.meta_window)"
              ".find(w => w.title === %s); if (!w) return null;"
              "const r = w.get_frame_rect(); return [r.x, r.y, r.width, r.height]; })()" % json.dumps(title))


def place(title, x, y):
    js("(() => { const w = global.get_window_actors().map(a => a.meta_window)"
       ".find(w => w.title === %s); w.move_frame(true, %d, %d); w.raise(); return 1; })()" % (json.dumps(title), x, y))
    pump(0.3)


class Mouse:
    IFACE = "org.gnome.Mutter.RemoteDesktop.Session"

    def __init__(self):
        flags = Gio.DBusConnectionFlags
        self.bus = Gio.DBusConnection.new_for_address_sync(
            os.environ["DBUS_SESSION_BUS_ADDRESS"],
            flags.AUTHENTICATION_CLIENT | flags.MESSAGE_BUS_CONNECTION, None, None)
        self.pushing, self.sent = False, 0
        self.path = call("org.gnome.Mutter.RemoteDesktop", "/org/gnome/Mutter/RemoteDesktop",
                         "org.gnome.Mutter.RemoteDesktop", "CreateSession", on=self.bus)[0]
        self.do("Start")

    def do(self, method, sig=None, args=(), fds=False):
        return call("org.gnome.Mutter.RemoteDesktop", self.path, self.IFACE, method, sig, args, fds, self.bus)

    def by(self, dx, dy):
        self.do("NotifyPointerMotionRelative", "(dd)", (dx, dy))

    def keep_pushing(self, step=4):
        """From a thread of its own: outward, `step` px every 2 ms, until stop()."""
        def work():
            due = time.monotonic()
            while self.pushing:
                self.by(step, 0)
                self.sent += 1
                due = max(due + 0.002, time.monotonic() - 0.002)
                time.sleep(max(0, due - time.monotonic()))
        self.pushing = True
        self.thread = threading.Thread(target=work, daemon=True)
        self.thread.start()

    def stop(self):
        if self.pushing:
            self.pushing = False
            self.thread.join()

    def key(self, name, code, down):
        log("hand:", name, "down" if down else "up")
        self.do("NotifyKeyboardKeycode", "(ub)", (code, down))
        pump(0.05)

    def where(self):
        return js("global.get_pointer()")

    def to(self, x, y):
        for _ in range(200):
            px, py, _mods = self.where()
            dx, dy = x - px, y - py
            if abs(dx) < 1 and abs(dy) < 1:
                return
            self.by(max(-25, min(25, dx)), max(-25, min(25, dy)))
            pump(0.006)
        raise RuntimeError("the pointer does not get to %s,%s, it is at %s" % (x, y, self.where()))

    def button(self, down):
        log("hand: button", "down" if down else "up")
        self.do("NotifyPointerButton", "(ib)", (LEFT, down))
        pump(0.05)


class Edge:
    """The capture at the right edge."""
    IFACE = "org.gnome.Mutter.InputCapture.Session"

    def __init__(self):
        self.path = call("org.gnome.Mutter.InputCapture", "/org/gnome/Mutter/InputCapture",
                         "org.gnome.Mutter.InputCapture", "CreateSession", "(u)", (1 | 2,))[0]
        self.activated, self.at, self.active = 0, None, False
        bus.signal_subscribe("org.gnome.Mutter.InputCapture", self.IFACE, None, self.path, None, 0, self.on_signal)
        self.ei = Ei(self.do("ConnectToEIS", fds=True), sender=False)
        eis.append(self.ei)
        pump(0.3)
        serial, zones = self.do("GetZones")
        log("zones:", zones)
        self.do("AddBarrier", "(u(iiii))", (serial, (W, 0, W, H)))
        self.do("Enable")

    def on_signal(self, _bus, _sender, _path, _iface, name, params):
        log("  capture signal:", name, params.unpack())
        if name == "Activated":
            self.activated += 1
            self.at = params.unpack()[2]
            self.active = True
        elif name in ("Deactivated", "Disabled"):
            self.active = False

    def do(self, method, sig=None, args=(), fds=False):
        return call("org.gnome.Mutter.InputCapture", self.path, self.IFACE, method, sig, args, fds)

    def release(self, inside=1, quiet=False):
        x, y = self.at
        self.active = False  # before the call: an Activated may come with its answer
        self.do("Release", "(a{sv})", ({"cursor_position": GLib.Variant("(dd)", (x - inside, y))},))
        if not quiet:
            log("capture: Release, the pointer is at", mouse.where())

    def push(self, must=True):
        """Moves outward until the capture starts."""
        before = self.activated
        for _ in range(100):
            mouse.by(20, 0)
            pump(0.008)
            if self.activated > before:
                return True
        if must:
            raise RuntimeError("no Activated at the edge")
        return False


class List:
    """An X11 client. Its window is never shown, so it cannot be under the pointer."""

    def __init__(self, name):
        self.d = xdisplay.Display(name)
        root = self.d.screen().root
        self.w = root.create_window(0, 0, 1, 1, 0, X.CopyFromParent)
        self.xdnd = self.d.get_atom("XdndSelection")
        self.prop = self.d.get_atom("TRY")
        self.d.flush()

    def ask(self, target="text/uri-list", quiet=False):
        owner = self.d.get_selection_owner(self.xdnd)
        start = time.monotonic()
        self.w.delete_property(self.prop)
        self.w.convert_selection(self.xdnd, self.d.get_atom(target), self.prop, X.CurrentTime)
        self.d.flush()
        result = "timeout"
        while time.monotonic() < start + 1.0:
            turn()
            if not self.d.pending_events():
                time.sleep(0.0005)
                continue
            ev = self.d.next_event()
            if isinstance(ev, xevent.SelectionNotify):
                if ev.property == X.NONE:
                    result = None
                else:
                    p = self.w.get_full_property(self.prop, X.AnyPropertyType)
                    result = [self.d.get_atom_name(a) for a in p.value] if target == "TARGETS" else bytes(p.value)
                break
        if not quiet:
            mapped = self.w.get_attributes().map_state != X.IsUnmapped
            log("list: %s -> %s in %.1f ms (owner %s, our window shown: %s)" % (
                target, "REFUSED" if result is None else result, (time.monotonic() - start) * 1000,
                "none" if owner == X.NONE else hex(owner.id), mapped))
        return result


def has_file(data):
    return isinstance(data, bytes) and b"drag-me.txt" in data


def middle(title):
    x, y, w, h = frame(title)
    return x + w // 2, y + 30 + h // 2


def start_drag(app=None, ready=has_file):
    app = app or source
    mouse.to(*middle(app.name))
    n = app.count("drag-begin")
    mouse.button(True)
    for _ in range(6):
        mouse.by(8, 0)
        pump(0.02)
    wait("drag-begin", lambda: app.count("drag-begin") > n)
    if lister:
        wait("the list", lambda: ready(lister.ask(quiet=True)), 2, must=False)


def escape_and_wait(limit=1.0, step=0):
    """Sends Escape; milliseconds until the list is refused, or None."""
    start = time.monotonic()
    if step:
        hand.step(step)
    hand.escape()
    log("Escape sent through libei")
    while time.monotonic() < start + limit:
        if lister.ask(quiet=True) is None:
            ms = (time.monotonic() - start) * 1000
            log("list refused %.1f ms after Escape" % ms)
            return ms
    log("the list is still there %.0f ms after Escape" % (limit * 1000))
    return None


def scene(name):
    log("")
    log("=== " + name)


def clean():
    """Nothing held, no capture, no drag."""
    mouse.stop()
    pump(0.05)
    if edge.active:
        edge.release()
    if mouse.where()[2] & 256:
        mouse.button(False)
    hand.escape()
    pump(0.15)


ONLY = os.environ.get("ONLY", "").split()


def run(name, what):
    if ONLY and name.split()[0] not in ONLY:
        return
    scene(name)
    try:
        what()
    except Exception as e:  # the next scene still runs
        answers.append("BROKEN %s: %s" % (name, e))
        log("BROKEN", name, e)
        traceback.print_exc()
        shot("broken-" + name.split()[0])
    try:
        clean()
    except Exception as e:
        log("clean:", e)


# --- the scenes

def s0():
    r = lister.ask()
    answer("2c", "nothing dragged: the list is refused", r is None)


def s0b():
    """What the capture gets of a click, so that a missing event below means something."""
    mouse.to(600, 650)
    edge.push()
    edge.ei.seen.clear()
    mouse.by(20, 0)
    mouse.button(True)
    mouse.button(False)
    pump(0.1)
    answer("K0", "nothing dragged, captured: motion and a click reach the capture", edge.ei.seen)


def s1():
    start_drag()
    lister.ask("TARGETS")
    r = lister.ask()
    answer("2a", "list readable during the drag, no window of ours shown", has_file(r))
    mouse.to(*middle("target"))
    n = target.count("DROP")
    mouse.button(False)
    ok = wait("drop", lambda: target.count("DROP") > n, 2, must=False)
    answer("K1", "counter-check: without edge and Escape the file is dropped", ok)
    pump(0.2)
    answer("2d", "after the drop the list is refused", lister.ask() is None)


def hang(app, word, times):
    """Today's program: let go during the push, nothing else. 0.6 s later it gives the input back."""
    seen = dict.fromkeys(("activated", "release to capture", "source not told", "still offered", "over target",
                          "dropped by next click"), 0)
    for _ in range(times):
        start_drag(app, lambda r: r != "timeout")
        ends, n = app.count("drag-end"), edge.activated
        edge.ei.seen.clear()
        seen["activated"] += edge.push(must=False)
        pump(0.05)
        if word == "file":
            has = has_file(lister.ask())
        mouse.button(False)
        seen["release to capture"] += "release" in edge.ei.seen
        pump(0.6)
        seen["source not told"] += app.count("drag-end") == ends
        edge.release()
        pump(0.1)
        seen["still offered"] += lister.ask("TARGETS") is not None
        enters, drops = target.count("enter"), target.count("DROP")
        mouse.to(*middle("target"))
        pump(0.1)
        seen["over target"] += target.count("enter") > enters
        mouse.button(True)
        mouse.button(False)
        seen["dropped by next click"] += wait("drop", lambda: target.count("DROP") > drops, 1, must=False)
        clean()
    if word == "file":
        answer("2b", "list readable while the capture is active", has)
    answer("4" + word[0], "let go during the push, %s drag, %d times" % (word, times), seen)


def s2e():
    start_drag()
    edge.push()
    mouse.button(False)
    pump(0.6)
    edge.release()
    drops, before = target.count("DROP"), has_file(lister.ask())
    ms = escape_and_wait()
    mouse.to(*middle("target"))
    mouse.button(True)
    mouse.button(False)
    pump(0.3)
    answer("4x", "a hanging file drag: Escape after Release ends it",
           "hung=%s, ended=%s, drops by the next click=%d" % (before, ms is not None, target.count("DROP") - drops))


def s2x():
    """The times of an answer; what a text and a program under XWayland answer."""
    start_drag()
    for where in ("at home", "while captured"):
        ms = []
        for _ in range(50):
            begin = time.monotonic()
            assert has_file(lister.ask(quiet=True))
            ms.append((time.monotonic() - begin) * 1000)
        answer("2t", "answer time %s, 50 times" % where,
               "median %.1f max %.1f ms" % (statistics.median(ms), max(ms)))
        if where == "at home":
            edge.push()
    clean()
    start_drag(text, lambda r: r != "timeout")
    answer("2w", "a text drag: TARGETS", lister.ask("TARGETS"))
    answer("2u", "a text drag: text/uri-list is refused", lister.ask() is None)
    clean()


def who():
    owner = lister.d.get_selection_owner(lister.xdnd)
    if owner == X.NONE:
        return "nobody"
    xid = int(next(line for line in x11.lines if line.startswith("xid")).split()[1], 16)
    return "the program" if owner.id >> 21 == xid >> 21 else "not the program (%#x)" % owner.id


def s2y():
    place("x11", 60, 420)
    start_drag(x11)
    answer("2x", "program under XWayland, during its drag: owner", who())
    lister.ask()
    mouse.to(*middle("target"))
    pump(0.2)
    n = target.count("DROP")
    mouse.button(False)
    answer("2X", "  dropped on the Wayland window", wait("drop", lambda: target.count("DROP") > n, 2, must=False))
    pump(1)
    answer("2y", "  1 s after the drop: owner", who())
    answer("2Y", "  1 s after the drop: the old list is still answered", has_file(lister.ask()))
    start_drag(x11)
    hand.escape()
    pump(1)
    answer("2z", "  1 s after Escape: owner", who())
    answer("2Z", "  1 s after Escape: the old list is still answered", has_file(lister.ask()))
    mouse.button(False)
    clean()
    start_drag()
    answer("2v", "  then a drag of a Wayland program: owner", who())
    lister.ask()
    clean()
    answer("2V", "  and after that: owner", who())


def s2z():
    """How a drag of a program under XWayland ends, and who owns the list then."""
    seen = dict.fromkeys(("Escape ended it within 1 s", "refused 1 s after a cancelled drag",
                          "activated at the edge", "release to capture", "over after that release", "dropped later"), 0)
    owners = []
    for _ in range(5):
        start_drag(x11)
        n = x11.count("drag-end")
        hand.escape()
        seen["Escape ended it within 1 s"] += wait("end", lambda: x11.count("drag-end") > n, 1, must=False)
        mouse.button(False)
        wait("end", lambda: x11.count("drag-end") > n, 1, must=False)
        pump(1)
        owners.append(who())
        seen["refused 1 s after a cancelled drag"] += lister.ask() is None
    for _ in range(5):
        start_drag(x11)
        n, drops = x11.count("drag-end"), target.count("DROP")
        edge.ei.seen.clear()
        seen["activated at the edge"] += edge.push(must=False)
        lister.ask()
        mouse.button(False)
        seen["release to capture"] += "release" in edge.ei.seen
        pump(0.6)
        seen["over after that release"] += x11.count("drag-end") > n
        edge.release()
        mouse.to(*middle("target"))
        mouse.button(True)
        mouse.button(False)
        pump(0.5)
        seen["dropped later"] += target.count("DROP") > drops
        clean()
    answer("2q", "drags of a program under XWayland, 5 times each", seen)
    answer("2Q", "  owner 1 s after a cancelled drag", owners)


def mask():
    p = lister.d.screen().root.query_pointer()
    return "%#x at %d,%d" % (p.mask & 0x1f00, p.root_x, p.root_y)


def mark_text(app):
    x, y, _w, _h = frame(app.name)
    mouse.to(x + 60, y + 80)
    mouse.button(True)
    for _ in range(6):
        mouse.by(10, 5)
        pump(0.02)


def scroll_bar(app):
    x, y, w, _h = frame(app.name)
    mouse.to(x + w - 7, y + 62)
    mouse.button(True)
    for _ in range(6):
        mouse.by(0, 5)
        pump(0.02)


def lone_release():
    """The hand has let go while we captured. Press now, so that only we get it, give back, release."""
    edge.ei.seen.clear()
    hand.click(True)
    wait("our own press", lambda: "press" in edge.ei.seen, 1)
    edge.release()
    pump(0.02)
    hand.click(False)
    pump(0.2)


def still(app, what):
    """Does the program go on marking or scrolling with no button held?"""
    n = app.count(what)
    x, y, _w, _h = frame(app.name)
    for dx, dy in ((100, 90), (200, 200), (90, 120)):
        mouse.to(x + dx, y + dy)
    pump(0.1)
    return app.count(what) > n


def m1():
    for repair in (False, True):
        for name, start, what in (("marking text", mark_text, "marked"), ("a scroll bar", scroll_bar, "scrolled")):
            for app in (marks, x11marks):
                place(app.name, 640, 40)
                seen = dict.fromkeys(("began", "goes on without a button", "press", "release", "x mask"), 0)
                for _ in range(5):
                    n = app.count(what)
                    start(app)
                    seen["began"] += app.count(what) > n
                    edge.push()
                    seen["x mask"] = mask()
                    mouse.button(False)
                    presses, releases = app.count("raw-press"), app.count("raw-release")
                    if repair:
                        lone_release()
                    else:
                        pump(0.3)
                        edge.release()
                    seen["release"] += app.count("raw-release") - releases
                    seen["press"] += app.count("raw-press") - presses
                    seen["goes on without a button"] += still(app, what)
                    clean()
                    mouse.button(True)
                    mouse.button(False)
                    pump(0.1)
                answer("7", "%s, %s, repair %s" % (name, app.name, repair), seen)


def m2():
    """The same repair for a window, a file at the edge, and a plain click after it."""
    seen = 0
    for _ in range(5):
        place("target", 500, 300)
        x, y, w, _h = frame("target")
        mouse.to(x + w // 2 - 60, y + 20)
        mouse.button(True)
        for _ in range(8):
            mouse.by(10, 5)
            pump(0.02)
        edge.push()
        mouse.button(False)
        lone_release()
        before = frame("target")
        for _ in range(10):
            mouse.by(-30, 0)
            pump(0.02)
        seen += before == frame("target")
        clean()
    answer("7w", "a window: stays where it was let go, of 5", seen)
    place("target", 640, 300)
    ends = drops = 0
    for _ in range(5):
        start_drag()
        n, d = source.count("drag-end"), target.count("DROP")
        edge.push()
        mouse.button(False)
        lone_release()
        ends += source.count("drag-end") > n
        drops += target.count("DROP") > d
        clean()
    answer("7f", "a file let go at the edge: the drag is over, of 5", "%d, dropped on the target %d" % (ends, drops))
    n = target.count("click-released")
    mouse.to(*middle("target"))
    mouse.button(True)
    mouse.button(False)
    pump(0.2)
    answer("7c", "the next click of the hand works", target.count("click-released") - n)
    # the lone release without the captured press
    place("target", 500, 300)
    x, y, w, _h = frame("target")
    mouse.to(x + w // 2 - 60, y + 20)
    mouse.button(True)
    for _ in range(8):
        mouse.by(10, 5)
        pump(0.02)
    edge.push()
    mouse.button(False)
    edge.release()
    hand.click(False)
    pump(0.2)
    before = frame("target")
    mouse.by(-100, 0)
    pump(0.1)
    answer("7l", "counter-check: a release without that press ends it", before == frame("target"))
    clean()
    mouse.button(True)
    mouse.button(False)


def m3():
    """What XWayland says of held buttons: during a drag, a window, and when all is over."""
    log("mask at rest", mask())
    start_drag(x11)
    answer("8a", "X mask during a file drag of an X11 program", mask())
    edge.push()
    answer("8b", "  and at the edge", mask())
    mouse.button(False)
    pump(0.1)
    edge.release()
    pump(0.1)
    answer("8c", "  let go while captured, given back", mask())
    clean()
    mouse.button(True)
    mouse.button(False)
    pump(0.2)
    answer("8d", "  after the next click", mask() + ", owner " + who())
    place("x11", 60, 420)
    x, y, w, _h = frame("x11")
    mouse.to(x + w // 2 - 60, y + 20)
    mouse.button(True)
    for _ in range(8):
        mouse.by(10, -5)
        pump(0.02)
    answer("8e", "X mask while an X11 window is moved (it is at %s)" % frame("x11")[:2], mask())
    edge.push()
    answer("8f", "  and at the edge", mask())
    edge.release()
    mouse.button(False)
    mouse.to(1000, 650)
    pump(0.2)
    answer("8g", "  let go at home, pointer on the desktop", mask())
    mouse.to(*middle("target"))
    answer("8h", "  pointer on a Wayland window", mask())
    place("x11", 60, 420)
    mouse.to(*middle("x11"))
    pump(0.1)
    answer("8i", "  pointer on an X11 window again", mask())


class SyncValue(C.Structure):
    _fields_ = [("hi", C.c_int), ("lo", C.c_uint)]


class SystemCounter(C.Structure):
    _fields_ = [("name", C.c_char_p), ("counter", C.c_ulong), ("resolution", SyncValue)]


class Idle:
    """Milliseconds since XWayland last got input, from the extension SYNC."""

    def __init__(self):
        self.x, self.ext = C.CDLL("libX11.so.6"), C.CDLL("libXext.so.6")
        self.x.XOpenDisplay.restype = C.c_void_p
        self.d = C.c_void_p(self.x.XOpenDisplay(x11_name.encode()))
        a, b, n = C.c_int(), C.c_int(), C.c_int()
        self.ext.XSyncQueryExtension(self.d, C.byref(a), C.byref(b))
        self.ext.XSyncInitialize(self.d, C.byref(a), C.byref(b))
        self.ext.XSyncListSystemCounters.restype = C.POINTER(SystemCounter)
        found = self.ext.XSyncListSystemCounters(self.d, C.byref(n))
        self.counters = {found[i].name.decode(): found[i].counter for i in range(n.value)}

    def ms(self):
        v = SyncValue()
        self.ext.XSyncQueryCounter(self.d, C.c_ulong(self.counters["IDLETIME"]), C.byref(v))
        return v.lo


def xstate():
    global idle
    if "idle" not in globals():
        idle = Idle()
        log("counters:", idle.counters)
    ms = idle.ms()
    return "%s, owner %s, idle %d ms" % (mask(), who(), ms)


def m5():
    """A drag of an X11 program that ends on the empty desktop, with no capture at all."""
    for _ in range(3):
        start_drag(x11)
        answer("9k", "file: held", xstate())
        mouse.to(1150, 650)
        answer("9l", "file: on the desktop", xstate())
        mouse.button(False)
        for wait_ms in (0.1, 0.8):
            pump(wait_ms)
            answer("9m", "file: let go %.1f s ago" % wait_ms, xstate())
        shot("m5")
        mouse.to(1000, 650)
        answer("9n", "file: moved on the desktop", xstate())
        mouse.to(*middle("target"))
        answer("9o", "file: moved over a Wayland window", xstate())
        mouse.button(True)
        mouse.button(False)
        pump(0.2)
        answer("9p", "file: clicked there", xstate())
        edge.push()
        answer("9q", "file: a bare push", xstate())
        edge.release()
        edge.push()
        answer("9r", "file: and again", xstate())
        edge.release()
        mouse.to(*middle("x11"))
        pump(0.2)
        answer("9s", "file: over the X11 window", xstate())
        clean()


def m4():
    """Is an old answer of XWayland about a held button known by its idle time?"""
    log("extensions:", lister.d.list_extensions())
    for name, start, app in (("file", lambda: start_drag(x11), x11), ("marking", lambda: mark_text(x11marks), x11marks),
                             ("scroll bar", lambda: scroll_bar(x11marks), x11marks)):
        for _ in range(3):
            start()
            answer("9a", name + ": held", xstate())
            edge.push()
            answer("9b", name + ": at the edge", xstate())
            for _ in range(5):
                edge.release()
                edge.push()
            answer("9c", name + ": pushed five times more", xstate())
            edge.release()
            mouse.to(1150, 650)
            answer("9d", name + ": back on the desktop, still held", xstate())
            mouse.button(False)
            pump(0.5)
            answer("9e", name + ": let go on the desktop", xstate())
            mouse.to(1000, 600)
            mouse.to(1150, 650)
            edge.push()
            answer("9f", name + ": a bare push then", xstate())
            edge.release()
            mouse.to(*middle("target"))
            mouse.button(True)
            mouse.button(False)
            pump(0.3)
            edge.push()
            answer("9g", name + ": a click on a Wayland window, a bare push", xstate())
            edge.release()
            mouse.to(*middle(app.name))
            pump(0.2)
            answer("9h", name + ": over the X11 window again", xstate())
            clean()


def s9():
    """Escape while a key is held that changes its meaning."""
    for name, code, at_edge in (("Alt", 56, False), ("Alt", 56, True), ("Ctrl", 29, True), ("Shift", 42, True)):
        start_drag()
        if at_edge:
            edge.push()
            pump(0.1)
            edge.release()
        mouse.key(name, code, True)
        ms = escape_and_wait(0.5)
        shot("%s-%s" % (name, at_edge))
        mouse.key(name, code, False)
        later = escape_and_wait(0.5) if ms is None else 0
        answer("5", "%s held%s, then Escape" % (name, ", after Release" if at_edge else ""),
               "drag ended: %s%s" % (ms is not None, "" if ms else "; Escape again without it: %s" % (later is not None)))
        clean()


def nautilus_drag():
    mouse.to(322, 160)
    mouse.button(True)
    for _ in range(6):
        mouse.by(0, 8)
        pump(0.02)
    wait("the list of Nautilus", lambda: has_file(lister.ask(quiet=True)), 3)
    log("Nautilus: TARGETS", lister.ask("TARGETS"))
    lister.ask()


def where_is_it():
    return "in its place" if os.path.exists(FILE) else \
        "MOVED into the folder" if os.path.exists("/tmp/try/from/folder/drag-me.txt") else "gone"


def back():
    if not os.path.exists(FILE):
        os.rename("/tmp/try/from/folder/drag-me.txt", FILE)
        pump(2)


def n1():
    nautilus_drag()
    edge.push()
    pump(0.1)
    edge.release()
    ms = escape_and_wait()
    edge.push()
    mouse.button(False)
    edge.release()
    mouse.to(491, 160)
    mouse.button(True)
    mouse.button(False)
    pump(1)
    answer("6a", "Nautilus: crossing with Escape, let go, home, click on the folder",
           "list refused after %s ms, file %s" % (ms and round(ms, 1), where_is_it()))
    back()


def n2():
    nautilus_drag()
    edge.push()
    pump(0.1)
    edge.release()
    mouse.to(491, 160)
    mouse.button(False)
    pump(1)
    answer("6b", "Nautilus counter-check: no Escape, let go over the folder", "file " + where_is_it())
    back()


def n3():
    nautilus_drag()
    edge.push()
    mouse.button(False)
    pump(0.6)
    edge.release()
    mouse.to(491, 160)
    before = where_is_it()
    shot("nautilus-hangs")
    mouse.button(True)
    mouse.button(False)
    pump(1)
    answer("6c", "Nautilus today: let go during the push, home, next click on the folder",
           "file %s, after the click %s" % (before, where_is_it()))
    back()


def s3():
    """The order of the plan, the hand rests between Release and Escape."""
    start_drag()
    edge.push()
    pump(0.1)
    cancels, drops, n = source.count("drag-cancel"), target.count("DROP"), edge.activated
    edge.release()
    ms = escape_and_wait()
    pump(0.1)
    answer("3a", "hand at rest: Escape after Release, the list is refused after", "%.1f ms" % ms if ms else "NEVER")
    answer("3b", "the source is told that the drag was cancelled", source.count("drag-cancel") > cancels)
    edge.ei.seen.clear()
    answer("3c", "the next motion outward activates again, button still held", edge.push(must=False))
    pump(0.05)
    mouse.button(False)
    got = wait("release", lambda: "release" in edge.ei.seen, 1, must=False)
    answer("3d", "the release comes to the capture then", got)
    edge.release()
    pump(0.1)
    clicks = target.count("click-released")
    mouse.to(*middle("target"))
    pump(0.2)
    mouse.button(True)
    mouse.button(False)
    ok = wait("click", lambda: target.count("click-released") > clicks, 1, must=False)
    answer("3f", "back home: no drop, and the first click works",
           "drops=%d click=%s" % (target.count("DROP") - drops, ok))


def rate(key, what, times, order, px=4):
    """The hand pushes outward every 2 ms all the time, also between Release and Escape."""
    ended, to_capture, again, moves, let_go, cancelled = [], 0, 0, 0, 0, 0
    speed = []
    for i in range(times):
        log("-- %s, %d of %d" % (key, i + 1, times))
        start_drag()
        cancels, n, sent, begun = source.count("drag-cancel"), edge.activated, mouse.sent, time.monotonic()
        mouse.keep_pushing(px)
        wait("Activated", lambda: edge.activated > n)
        pump(0.15)  # the push has to last that long
        edge.ei.seen.clear()
        ms = order()
        speed.append((mouse.sent - sent) / (time.monotonic() - begun))
        to_capture += "key press" in edge.ei.seen
        if ms is not None:
            ended.append(ms)
            pump(0.02)
            cancelled += source.count("drag-cancel") > cancels
            again += wait("Activated again", lambda: edge.active, 1.5, must=False)
            edge.ei.seen.clear()
            pump(0.03)
            moves += "motion" in edge.ei.seen
        edge.ei.seen.clear()
        mouse.stop()
        mouse.button(False)
        let_go += ms is not None and wait("release", lambda: "release" in edge.ei.seen, 1, must=False)
        clean()
        if lister.ask(quiet=True) is not None:
            log("the drag is still there after cleaning up")
    times_ms = "median %.1f max %.1f ms" % (statistics.median(ended), max(ended)) if ended else "-"
    answer(key, what, "ended %d/%d (%s), Escape went to the capture %d/%d, source cancelled %d, crossed again %d, motion comes then %d, "
           "release came %d; %d motions/s" % (len(ended), times, times_ms, to_capture, times, cancelled, again, moves, let_go,
                                              statistics.mean(speed)))


def plain_order(inside=1, step=0):
    def order():
        edge.release(inside, quiet=True)
        return escape_and_wait(0.3, step)
    return order


def no_escape():
    edge.release(quiet=True)
    end = time.monotonic() + 0.3
    start = time.monotonic()
    while time.monotonic() < end:
        if lister.ask(quiet=True) is None:
            return (time.monotonic() - start) * 1000
    return None


def disabled():
    edge.active = False
    edge.do("Disable")
    ms = escape_and_wait(0.3)
    edge.do("Enable")
    return ms


def three_tries():
    """The plan: at most three Escapes in 300 ms, each after a Release."""
    start = time.monotonic()
    for _ in range(3):
        edge.release(quiet=True)
        if escape_and_wait(0.1) is not None:
            return (time.monotonic() - start) * 1000
        wait("Activated", lambda: edge.active, 0.05, must=False)
        if not edge.active:
            break
    return None


def s4():
    """The same as the crossing, but no Escape."""
    start_drag()
    edge.push()
    pump(0.1)
    edge.release()
    pump(1.0)
    answer("K4", "no Escape: 1 s later the list is still there", has_file(lister.ask()))
    mouse.to(*middle("target"))
    n = target.count("DROP")
    mouse.button(False)
    ok = wait("drop", lambda: target.count("DROP") > n, 2, must=False)
    answer("K5", "no Escape: the same drag drops the file at home", ok)


def s5():
    start_drag()
    edge.push()
    pump(0.1)
    edge.ei.seen.clear()
    ms = escape_and_wait(0.5)
    answer("3g", "Escape while the capture is active reaches the drag", ms is not None)
    answer("3h", "  it goes to the capture instead", "key press" in edge.ei.seen)


def window_drag(at_edge, end):
    place("target", 500, 300)
    x, y, w, _h = frame("target")
    mouse.to(x + w // 2 - 60, y + 20)
    mouse.button(True)
    for _ in range(8):
        mouse.by(10, 5)
        pump(0.02)
    moved = frame("target")
    log("window is at", moved, "after the first motion; it was at", [x, y])
    if moved[:2] == [x, y]:
        raise RuntimeError("the window does not move")
    if at_edge:
        edge.ei.seen.clear()
        edge.push()
        answer("4b", "a window: Activated comes, XdndSelection is refused", lister.ask() is None)
        mouse.button(False)
        got = wait("release", lambda: "release" in edge.ei.seen, 1, must=False)
        answer("4c", "a window: the release goes to the capture", got)
        edge.release()
    else:
        mouse.button(False)
    pump(0.3)
    if end == "escape":
        hand.escape()
        log("Escape sent through libei")
        pump(0.3)
    held = bool(mouse.where()[2] & 256)
    before = frame("target")
    for _ in range(10):
        mouse.by(-30, 0)
        pump(0.02)
    after = frame("target")
    log("no button held: %s; the pointer goes 300 to the left; window %s -> %s" % (not held, before, after))
    shot("window-%s-%s" % ("edge" if at_edge else "plain", end))
    return before[:2] != after[:2]


def s6():
    follows = window_drag(True, "click")
    answer("4d", "a window: let go during the push, it hangs on the pointer", follows)
    mouse.button(True)
    mouse.button(False)
    before = frame("target")
    for _ in range(5):
        mouse.by(-30, 0)
        pump(0.02)
    after = frame("target")
    log("after a click: window %s -> %s" % (before, after))
    answer("4e", "a window: after the next click it no longer follows", before == after)


def s7():
    answer("K6", "counter-check: let go away from the edge, it follows", window_drag(False, "click"))


def s8():
    answer("4f", "a window: Escape after Release, it still follows", window_drag(True, "escape"))


# --- go

try:
    wait("GNOME Shell", lambda: shell.poll() is not None or owned("org.gnome.Shell") and
         owned("org.gnome.Mutter.InputCapture") and owned("org.gnome.Mutter.RemoteDesktop"), 60)
    if shell.poll() is not None:
        raise RuntimeError("GNOME Shell ended: %s" % shell.returncode)
    pump(3)
    log("GNOME Shell", call("org.gnome.Shell", "/org/gnome/Shell", "org.freedesktop.DBus.Properties", "Get",
                             "(ss)", ("org.gnome.Shell", "ShellVersion"))[0])
    for key in ("enable-hot-corners", "enable-animations"):
        subprocess.run(["gsettings", "set", "org.gnome.desktop.interface", key, "false"], check=True)
    call("org.gnome.Shell", "/org/gnome/Shell", "org.freedesktop.DBus.Properties", "Set", "(ssv)",
         ("org.gnome.Shell", "OverviewActive", GLib.Variant("b", False)))
    env = dict(os.environ, WAYLAND_DISPLAY="wayland-try", GDK_BACKEND="wayland", GSK_RENDERER="cairo")
    x11_name = js("imports.gi.GLib.getenv('DISPLAY')")
    os.environ["XAUTHORITY"] = js("imports.gi.GLib.getenv('XAUTHORITY')") or ""
    log("XWayland is", x11_name)
    # Without a program that uses it, GNOME does not start XWayland.
    NO_X = os.environ.get("PART") == "no-xwayland"
    lister = None if NO_X else List(x11_name)
    source = App("source", ["/usr/bin/python3", HERE + "/app.py", "source", FILE], env)
    target = App("target", ["/usr/bin/python3", HERE + "/app.py", "target", FILE], env)
    text = App("text", ["/usr/bin/python3", HERE + "/app.py", "text", FILE], env)
    x11 = None if NO_X else App("x11", ["/usr/bin/python3", HERE + "/app.py", "x11", FILE],
              dict(env, GDK_BACKEND="x11", DISPLAY=x11_name, XAUTHORITY=os.environ["XAUTHORITY"]))
    wait("the windows", lambda: all(frame(app.name) for app in apps), 40)
    pump(1)
    place("text", 440, 20)
    if x11:
        place("x11", 60, 420)
    place("source", 60, 60)
    place("target", 640, 300)
    log("frames:", frame("source"), frame("target"))
    mouse = Mouse()
    second = Mouse()
    hand = Ei(second.do("ConnectToEIS", "(a{sv})", ({},), fds=True), sender=True)
    eis.append(hand)
    wait("a keyboard to send Escape with", lambda: hand.keyboard and hand.pointer)
    edge = Edge()
    shot("start")

    run("s0 nothing is dragged", s0)
    run("s0b a click while captured", s0b)
    run("s1 an ordinary drag and drop", s1)
    run("s6 a window at the edge", s6)
    run("s6 again", s6)
    run("s6 again", s6)
    run("s7 a window, let go elsewhere", s7)
    run("s8 a window at the edge, then Escape", s8)
    place("target", 640, 300)
    run("s2f a file, let go at the edge", lambda: hang(source, "file", 5))
    run("s2t a text, let go at the edge", lambda: hang(text, "text", 5))
    run("s2e hanging, then Escape", s2e)
    run("s3 the order of the plan", s3)
    run("s4 the same without Escape", s4)
    run("s5 Escape while captured", s5)
    run("r1 Release, Escape", lambda: rate("3r1", "pushing on: Release, Escape", 20, plain_order()))
    run("r0 Release, no Escape", lambda: rate("3r0", "pushing on: Release, no Escape (counter-check)", 5, no_escape))
    run("r2 Release, step, Escape", lambda: rate("3r2", "pushing on: Release, 100 px inward + Escape on one socket",
                                                 20, plain_order(step=-100.0)))
    run("r3 Release far inside, Escape", lambda: rate("3r3", "pushing on: Release 200 px inside, Escape", 20,
                                                      plain_order(inside=200)))
    run("r3b the same, fast", lambda: rate("3r3b", "pushing on, 30 px each: Release 200 px inside, Escape", 20,
                                           plain_order(inside=200), 30))
    run("r5 three tries", lambda: rate("3r5", "pushing on: Release and Escape, up to 3 times", 20, three_tries))
    run("s2x answers", s2x)
    run("s2y XWayland", s2y)
    run("s2z XWayland, how it ends", s2z)
    run("s9 Alt", s9)
    marks = App("marks", ["/usr/bin/python3", HERE + "/app.py", "marks", FILE], env)
    x11marks = None if NO_X else App("x11marks", ["/usr/bin/python3", HERE + "/app.py", "x11marks", FILE],
                   dict(env, GDK_BACKEND="x11", DISPLAY=x11_name, XAUTHORITY=os.environ["XAUTHORITY"]))
    wait("the windows", lambda: frame("marks") and (NO_X or frame("x11marks")), 20)
    pump(1)
    if "e2e" in ONLY:
        exec(compile(open(HERE + "/real.py").read(), "real.py", "exec"), globals())
        raise SystemExit

    run("m1 marking and scrolling", m1)
    place("marks", 860, 420)
    place("x11marks", 880, 440)
    place("x11", 60, 420)
    place("source", 60, 60)
    run("m2 the repair", m2)
    run("m3 XWayland and buttons", m3)
    # Not under the way of the pointer: over a window of an X11 program all is different.
    place("x11marks", 60, 60)
    place("source", 60, 60)
    run("m5 let go on the desktop", m5)
    place("marks", 440, 400)
    run("m4 old answers", m4)
    scene("Nautilus")
    place("target", 900, 420)
    env2 = {k: v for k, v in env.items() if k != "GSK_RENDERER"}
    App("nautilus", ["nautilus", "--new-window", "/tmp/try/from"], env2)
    pump(8)
    log("windows:", js("global.get_window_actors().map(a => a.meta_window.title)"))
    if frame("from"):
        place("from", 40, 40)
        log("frame:", frame("from"))
    shot("nautilus")
    run("n1 Nautilus with Escape", n1)
    run("n2 Nautilus without Escape", n2)
    run("n3 Nautilus let go at the edge", n3)
    place("source", 60, 60)
    run("r4 Disable, Escape, Enable", lambda: rate("3r4", "pushing on: Disable, Escape, Enable", 10, disabled))
except SystemExit:
    pass
except Exception:
    traceback.print_exc()
    answers.append("BROKEN before the end")
finally:
    log("")
    print("\n".join(["", "SUMMARY"] + answers), flush=True)
    for app in apps:
        app.p.terminate()
    shell.terminate()
    try:
        shell.wait(10)
    except subprocess.TimeoutExpired:
        shell.kill()
    print("--- end of shell.log")
    print("".join(open(OUT + "/shell.log", errors="replace").readlines()[-25:]))
sys.exit(any(a.startswith("BROKEN") for a in answers))
