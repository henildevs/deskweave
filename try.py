# SPDX-License-Identifier: GPL-3.0-only
"""Drags on GNOME Shell without a screen: what do the edge, XdndSelection and Escape do?

The hand on the mouse is RemoteDesktop.NotifyPointer*. The capture is Mutter's InputCapture, the
interface behind the portal. Escape comes from a second RemoteDesktop session, through libei.
"""
import ctypes as C
import json
import os
import subprocess
import sys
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
ei.ei_device_frame.argtypes = [C.c_void_p, C.c_uint64]
POINTER, KEYBOARD, BUTTON = 1, 4, 32


class Ei:
    def __init__(self, fd, sender):
        self.sender = sender
        self.ctx = (ei.ei_new_sender if sender else ei.ei_new_receiver)(None)
        ei.ei_configure_name(self.ctx, b"try")
        assert ei.ei_setup_backend_fd(self.ctx, fd) == 0
        self.keyboard = None
        self.seen = []

    def dispatch(self):
        ei.ei_dispatch(self.ctx)
        while ev := ei.ei_get_event(self.ctx):
            kind = ei.ei_event_get_type(ev)
            if kind == 3:  # seat added
                caps = [KEYBOARD] if self.sender else [KEYBOARD, POINTER, BUTTON]
                ei.ei_seat_bind_capabilities(ei.ei_event_get_seat(ev), *[C.c_int(c) for c in caps], C.c_void_p(None))
            elif kind == 8 and self.sender:  # device resumed
                device = ei.ei_event_get_device(ev)
                if ei.ei_device_has_capability(device, KEYBOARD):
                    self.keyboard = ei.ei_device_ref(device)
                    ei.ei_device_start_emulating(self.keyboard, 1)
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
shell = subprocess.Popen(
    ["gnome-shell", "--headless", "--wayland", "--unsafe-mode", "--virtual-monitor", "%dx%d" % (W, H),
     "--wayland-display", "wayland-try"], stdout=shell_log, stderr=subprocess.STDOUT)
bus = Gio.bus_get_sync(Gio.BusType.SESSION)


def call(name, path, iface, method, sig=None, args=(), fds=False):
    v = GLib.Variant(sig, args) if sig else None
    if fds:
        res, fdl = bus.call_with_unix_fd_list_sync(name, path, iface, method, v, None, 0, 10000, None, None)
        return fdl.get(res.unpack()[0])
    return bus.call_sync(name, path, iface, method, v, None, 0, 10000, None).unpack()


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
        self.path = call("org.gnome.Mutter.RemoteDesktop", "/org/gnome/Mutter/RemoteDesktop",
                         "org.gnome.Mutter.RemoteDesktop", "CreateSession")[0]
        self.do("Start")

    def do(self, method, sig=None, args=(), fds=False):
        return call("org.gnome.Mutter.RemoteDesktop", self.path, self.IFACE, method, sig, args, fds)

    def by(self, dx, dy):
        self.do("NotifyPointerMotionRelative", "(dd)", (dx, dy))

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

    def release(self):
        x, y = self.at
        self.do("Release", "(a{sv})", ({"cursor_position": GLib.Variant("(dd)", (x - 1, y))},))
        self.active = False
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


def start_drag():
    mouse.to(*middle("source"))
    n = source.count("drag-begin")
    mouse.button(True)
    for _ in range(6):
        mouse.by(8, 0)
        pump(0.02)
    wait("drag-begin", lambda: source.count("drag-begin") > n)
    wait("the list", lambda: has_file(lister.ask(quiet=True)), 2, must=False)


def escape_and_wait(limit=1.0):
    """Sends Escape; milliseconds until the list is refused, or None."""
    start = time.monotonic()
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
    if edge.active:
        edge.release()
    if mouse.where()[2] & 256:
        mouse.button(False)
    hand.escape()
    pump(0.3)


def run(name, what):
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


def s2():
    start_drag()
    edge.ei.seen.clear()
    ok = edge.push(must=False)
    answer("1a", "Activated comes during the drag of a file", ok)
    pump(0.1)
    answer("2b", "list readable while the capture is active", has_file(lister.ask()))
    ends = source.count("drag-end")
    mouse.button(False)
    got = wait("release", lambda: "release" in edge.ei.seen, 1, must=False)
    answer("1b", "the release of the button comes to the capture", got)
    pump(0.3)
    answer("1c", "the drag at home does not see that release (it hangs)", source.count("drag-end") == ends)
    edge.release()
    pump(0.2)
    answer("K2", "without Escape: list still readable with no button held", has_file(lister.ask()))
    mouse.to(*middle("target"))
    n = target.count("DROP")
    mouse.button(True)
    mouse.button(False)
    ok = wait("drop", lambda: target.count("DROP") > n, 1.5, must=False)
    answer("K3", "without Escape: the next click at home drops the file", ok)


def crossing(pushing, disable):
    """The order of the plan. `pushing`: the hand goes on moving outward meanwhile."""
    start_drag()
    edge.push()
    pump(0.1)
    lister.ask()
    cancels, drops, n = source.count("drag-cancel"), target.count("DROP"), edge.activated
    edge.ei.seen.clear()
    edge.release()
    if disable:
        edge.do("Disable")
        log("capture: Disable")
    if pushing:
        for _ in range(3):
            mouse.by(20, 0)
        pump(0.02)
    ms = escape_and_wait()
    pump(0.1)
    key = ("d" if disable else "") + ("p" if pushing else "")
    answer("3a" + key, "Escape%s%s: the list is refused after" % (
        " while the hand pushes on" if pushing else "", ", capture disabled" if disable else ""),
        "%.1f ms" % ms if ms is not None else "NEVER")
    answer("3b" + key, "the source is told that the drag was cancelled", source.count("drag-cancel") > cancels)
    if pushing and not disable:
        answer("3e", "the capture came back before Escape, and got the Escape",
               edge.activated > n and "key press" in edge.ei.seen)
        return
    if disable:
        edge.do("Enable")
        log("capture: Enable")
    edge.ei.seen.clear()
    again = edge.push(must=False)
    answer("3c" + key, "the next motion outward activates again, button still held", again)
    pump(0.05)
    mouse.button(False)
    got = wait("release", lambda: "release" in edge.ei.seen, 1, must=False)
    answer("3d" + key, "the release comes to the capture then", got)
    edge.release()
    pump(0.1)
    clicks = target.count("click-released")
    mouse.to(*middle("target"))
    pump(0.2)
    mouse.button(True)
    mouse.button(False)
    ok = wait("click", lambda: target.count("click-released") > clicks, 1, must=False)
    answer("3f" + key, "back home: no drop, and the first click works",
           "drops=%d click=%s" % (target.count("DROP") - drops, ok))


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
        answer("4a", "a window: Activated comes during its drag", True)
        answer("4b", "a window: XdndSelection is refused", lister.ask() is None)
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
    x11 = js("imports.gi.GLib.getenv('DISPLAY')")
    os.environ["XAUTHORITY"] = js("imports.gi.GLib.getenv('XAUTHORITY')") or ""
    log("XWayland is", x11)
    lister = List(x11)
    source = App("source", ["/usr/bin/python3", HERE + "/app.py", "source", FILE], env)
    target = App("target", ["/usr/bin/python3", HERE + "/app.py", "target", FILE], env)
    wait("the windows", lambda: frame("source") and frame("target"), 40)
    pump(1)
    place("source", 60, 60)
    place("target", 640, 300)
    log("frames:", frame("source"), frame("target"))
    mouse = Mouse()
    second = Mouse()
    hand = Ei(second.do("ConnectToEIS", "(a{sv})", ({},), fds=True), sender=True)
    eis.append(hand)
    wait("a keyboard to send Escape with", lambda: hand.keyboard)
    edge = Edge()
    shot("start")

    run("s0 nothing is dragged", s0)
    run("s1 an ordinary drag and drop", s1)
    run("s2 let go at the edge, no Escape", s2)
    run("s3 the order of the plan", lambda: crossing(False, False))
    run("s4 the same without Escape", s4)
    run("s5 Escape while captured", s5)
    run("s3p the hand pushes on", lambda: crossing(True, False))
    run("s3dp pushes on, capture disabled meanwhile", lambda: crossing(True, True))
    run("s6 a window at the edge", s6)
    place("target", 640, 300)
    run("s7 a window, let go elsewhere", s7)
    run("s8 a window at the edge, then Escape", s8)
    place("target", 640, 300)

    scene("Nautilus")
    env2 = {k: v for k, v in env.items() if k != "GSK_RENDERER"}
    App("nautilus", ["nautilus", "--new-window", "/tmp/try/from"], env2)
    pump(8)
    log("windows:", js("global.get_window_actors().map(a => a.meta_window.title)"))
    if frame("from"):
        place("from", 40, 40)
        log("frame:", frame("from"))
    shot("nautilus")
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
