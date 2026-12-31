# SPDX-License-Identifier: GPL-3.0-only
"""Run by gnome-desktop-test.sh, which says what this is. With `window NAME` it is a window to drag and to mark text in,
and with `window NAME FILE...` one to drag these files out of."""
import json
import os
import subprocess
import sys
import threading
import time

import gi
from gi.repository import Gio, GLib

from desktop_test import (BIN, DIR, Daemon, FarMouse, check, comes, driving, far_screen, has_it_back, lines, log, pair, run, start,
                          takes_back, used_at_the_edge, wait)

LEFT, RIGHT_ALT, LEFT_SHIFT, KEY_A = 0x110, 100, 42, 30
WIDTH, HEIGHT = 1280, 720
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

ROUNDS = int(sys.argv[2])
bus = Gio.bus_get_sync(Gio.BusType.SESSION)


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

    def wheel(self):
        self.do("NotifyPointerAxisDiscrete", "(ui)", 0, 1)

    def key(self, code, down):
        self.do("NotifyKeyboardKeycode", "(ub)", code, down)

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


def allow(daemon, linked, *args):
    """GNOME asks only while the other computer is there, and each change of what is allowed makes a new link."""
    env = {k: v for k, v in {**os.environ, **daemon.env}.items() if v is not None}
    say_yes(lambda: subprocess.Popen([BIN + "/deskweave", *args], stdout=subprocess.DEVNULL, env=env), linked).wait(30)


def say_yes(act, meanwhile=lambda: None):
    """Does what GNOME asks about."""
    known = {w[0] for w in windows()}
    done = act()
    asks = lambda: next((w for w in windows() if w[0] not in known and w[3] > 100), None)
    wait("question of GNOME", lambda: (meanwhile(), asks())[1])
    time.sleep(1)  # it is drawn, and takes clicks
    title, x, y, w, _h = asks()
    # The switch "Allow", then the button "Share" at the top. From GNOME 51 on "Remember this selection" is above the switch.
    switch = 157 if "Remote" in title else 152 if VERSION >= 51 else 123
    for place in (x + w - 80, y + switch), (x + w - 40, y + 24):
        mouse.to(*place)
        mouse.click()
        time.sleep(0.4)  # the switch moves, and the button is grey until then
    wait("end of the question", lambda: frame(title) is None)
    return done


def go_home():
    mouse.rest()
    if driving():
        for down in (True, False, True, False):
            mouse.key(RIGHT_ALT, down)
            time.sleep(0.03)
        wait("way back", lambda: not driving() and has_it_back())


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
        left = far.where() * HEIGHT
        # After a hand here ended it, it has to wait.
        far.push(-20, lambda: lines("A", "kvm: entered route") > entered)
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
    far.key(LEFT_SHIFT, 1)
    check("and a key that it holds is held", comes(lambda: js("global.get_pointer()")[2] & 1, 3))
    far.push(20, lambda: not driving("B"))
    check("until it leaves", comes(lambda: not js("global.get_pointer()")[2] & 1, 3))
    far.key(LEFT_SHIFT, 0)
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
    takes_back(far, mouse.by)

    if VERSION >= 51:
        return  # see `main`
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


def lock(is_on):
    # As at a real screen: with only pretended ones GNOME would go on with everything that controls it.
    js("global.backend.is_headless = () => false; 1")
    js("Main.screenShield.lock(false); 1" if is_on else "Main.screenShield.deactivate(false); 1")
    wait("lock" if is_on else "unlock", lambda: js("Main.screenShield.locked") == is_on)


def locked_screen(far):
    """GNOME ends both directions when it locks, and the mouse of this test. Afterwards both work again, and nobody is asked."""
    global mouse
    known = {w[0] for w in windows()}
    entered = lambda: lines("A", "kvm: entered route")

    def comes_in(limit=15):  # who had to go for a hand here waits longer
        before = entered()
        for _ in range(40):  # away from the edge first
            far.by(20, 0)
        time.sleep(0.6)
        end = time.monotonic() + limit
        while entered() == before and time.monotonic() < end:
            far.by(-20, 0)
        return entered() > before

    for who in "A", "B":
        if who == "A":
            mouse.to(1200, 650)
            time.sleep(0.6)
            mouse.push()
            check("the pointer crosses before the lock", comes(driving, 3))
        else:
            check("the other computer is in before the lock", comes_in())
        lock(True)
        check("GNOME is locked: the pointer is home", comes(lambda: not driving(who), 2))
        refused = lines("A", "cannot come in: locked")
        check("nobody comes in", not comes_in(2))
        # GNOME alone would refuse it, too, but without the reason.
        check("and Weave says why", lines("A", "cannot come in: locked") > refused)
        check("and is sent back", comes(lambda: not driving("B"), 5))
        lock(False)
        mouse = Mouse()
        check("it is unlocked: the pointer crosses", comes(lambda: bare()[0], 10))
        check("and the other computer comes in", comes_in())
        far.push(20, lambda: not driving("B"))
    check("nobody was asked", {w[0] for w in windows()} <= known)


def screens(number):
    """With the second one a piece of the right edge of the first is left, above it."""
    to = "org.gnome.Mutter.DisplayConfig", "/org/gnome/Mutter/DisplayConfig", "org.gnome.Mutter.DisplayConfig"
    serial, monitors, *_ = call(*to, "GetCurrentState")
    monitors.sort()
    used = [(WIDTH * i, 100 * i, 1.0, 0, i == 0, [(m[0][0], m[1][0][0], {})]) for i, m in enumerate(monitors[:number])]
    call(*to, "ApplyMonitorsConfig", "(uua(iiduba(ssa{sv}))a{sv})", serial, 1, used, {})
    wait(f"{number} screens", lambda: js("global.display.get_n_monitors()") == number)


def layout(number):
    js(f"Main.panel.statusArea.keyboard._inputSourceManager.inputSources[{number}].activate(true); 1")
    time.sleep(1)


def fourth_layout():
    """To the fourth layout and back, GNOME brings another keyboard map."""
    for number in 3, 0:
        layout(number)
        check("after a change of the layout the pointer crosses, and nobody is asked", bare()[0])


def layouts_after_a_screen():
    """A new screen has ended the capture on GNOME 46, and another one has begun."""
    for number in 3, 0, 3, 0:
        layout(number)
    check("after a new screen the layout can change", js("1") == 1)


def two_screens(far):
    """GNOME stops the pointer that comes in at that piece of edge, if it lies on its way."""
    if VERSION < 51:
        say_yes(lambda: screens(2))  # GNOME 46 needs a new session for new edges
    else:
        screens(2)
        time.sleep(1)
    for down in 0, -300:
        mouse.to(1200, 20)
        time.sleep(1.1)  # as in `visit`; GNOME has said by then that there are two screens
        far.by(0, down)
        want = far.where() * (HEIGHT + 100 - 1)
        entered = lines("A", "kvm: entered route")
        far.push(-20, lambda: driving("B"))
        wait("answer", lambda: lines("A", "kvm: entered route") > entered)
        there = lambda: mouse.where()[0] >= WIDTH and abs(mouse.where()[1] - want) < 9
        check("with two screens it comes in where it left", comes(there, 2), (mouse.where(), round(want)))
        far.push(20, lambda: not driving("B"))


def desktop():
    """Starts GNOME, and gives what the programs in it need."""
    global VERSION
    subprocess.run(["gsettings", "set", "org.gnome.desktop.input-sources", "sources",
                    "[('xkb', 'us'), ('xkb', 'de'), ('xkb', 'fr'), ('xkb', 'pl')]"], check=True)
    os.environ["MALLOC_PERTURB_"] = "165"  # a mistake with memory shows at once, and not only sometimes
    start("shell", ["gnome-shell", "--headless", "--wayland", "--unsafe-mode", *["--virtual-monitor", f"{WIDTH}x{HEIGHT}"] * 2,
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
    VERSION = int(version[0].split(".")[0])
    for key in "enable-hot-corners", "enable-animations":
        subprocess.run(["gsettings", "set", "org.gnome.desktop.interface", key, "false"], check=True)
    # A window that is let go at the edge would fill half of the screen.
    subprocess.run(["gsettings", "set", "org.gnome.mutter", "edge-tiling", "false"], check=True)
    screens(1)
    js("Main.overview.hide(); 1")
    wait("desktop", lambda: not js("Main.overview.visible"))
    env = {name: js(f"imports.gi.GLib.getenv('{name}')") or "" for name in ("DISPLAY", "XAUTHORITY")}
    env["WAYLAND_DISPLAY"] = "wayland-try"
    subprocess.run(["dbus-update-activation-environment", "XDG_CURRENT_DESKTOP=GNOME", "XDG_SESSION_TYPE=wayland",
                    *(f"{k}={v}" for k, v in env.items())], check=True)
    return env


def main():
    global mouse
    env = desktop()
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

    screen = far_screen()
    a = Daemon("A", 1826, **env)
    b = Daemon("B", 1827, **screen)
    id_a, id_b, linked = pair(a, b)
    b.cli("allow", id_a, "be-controlled")
    b.cli("allow", id_a, "files")
    a.cli("allow", id_b, "drag")
    b.cli("kvm", "place", id_a, "left")
    a.cli("kvm", "place", id_b, "right")
    allow(a, linked, "allow", id_b, "be-controlled")
    allow(a, linked, "allow", id_b, "control")
    wait("second link", linked)

    for _ in range(ROUNDS):
        crossed, took = bare()
        check("the bare pointer crosses", crossed, f"after {took:.2f} s")
    fourth_layout()
    for _ in range(ROUNDS):
        files_cross(files)
    held = ("a window", hold_window), ("marked text", hold_text), ("a scroll bar", hold_scroll_bar), ("dragged text", hold_dragged_text)
    # GNOME 51 lets a pointer over that holds something else than a file: there is no strip (plan 04e, part 3).
    if VERSION >= 51:
        log("left out: " + ", ".join(name for name, _ in held) + ", and a held button while the other computer comes in")
        held = ()
    for name, hold in held:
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
    if VERSION >= 51:  # only its container has a login manager, without which GNOME does not lock
        for _ in range(ROUNDS):
            locked_screen(far)
    crossed, took = bare()
    check("the bare pointer still crosses", crossed, f"after {took:.2f} s")
    used_at_the_edge(mouse, WIDTH, 44, **env, GDK_BACKEND="wayland")
    two_screens(far)
    layouts_after_a_screen()
    a.process.terminate()
    a.process.wait(10)
    a.start()
    wait("link after the start", linked)
    allowed = lambda: "backend libei" in a.cli("kvm")
    check("GNOME does not ask again who may control this computer", comes(allowed, 10))
    check("the strip was not given up", not lines("A", "does not say whether a window"))


if __name__ == "__main__":
    run(main)
