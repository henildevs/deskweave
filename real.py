# SPDX-License-Identifier: GPL-3.0-only
"""The real program, before and after the change. A drives on this desktop, B stands on an Xvfb.

Runs inside try.py. The questions of the portal are answered by the simulated mouse.
"""
edge.do("Close")
subprocess.run(["dbus-update-activation-environment", "WAYLAND_DISPLAY=wayland-try", "DISPLAY=" + x11_name,
                "XAUTHORITY=" + os.environ["XAUTHORITY"], "XDG_CURRENT_DESKTOP=GNOME", "XDG_SESSION_TYPE=wayland"],
               check=True)
xvfb = subprocess.Popen(["Xvfb", ":77", "-screen", "0", "1280x800x24", "-nolisten", "tcp"],
                        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


class Daemon:
    def __init__(self, version, name, port, env):
        self.bin = "%s/bins/%s/" % (HERE, version)
        self.dir = "/tmp/try/%s-%s" % (version, name)
        os.makedirs(self.dir + "/config")
        os.makedirs(self.dir + "/run", 0o700)
        json.dump({"deviceName": name, "mdns": False, "icon": False}, open(self.dir + "/config/config.json", "w"))
        self.port = port
        self.env = dict(os.environ, HOME=self.dir, DESKWEAVE_RUNTIME_DIR=self.dir + "/run",
                        DESKWEAVE_CONFIG_DIR=self.dir + "/config", DESKWEAVE_DATA_DIR=self.dir + "/data",
                        DESKWEAVE_TCP_PORT=str(port), DESKWEAVE_UDP_PORT=str(port), DESKWEAVE_LOG="debug",
                        DESKWEAVE_DISCOVERY_TARGETS="", DESKWEAVE_TEST_MODE="1", DESKWEAVE_TEST_NO_CLIPBOARD="1",
                        DESKWEAVE_POLICY_FILE="/nonexistent/policy.json", **env)
        for k in ("XDG_CONFIG_HOME", "XDG_DATA_HOME"):
            self.env.pop(k, None)
        self.path = "%s/%s-%s.log" % (OUT, version, name)
        self.p = subprocess.Popen([self.bin + "deskweaved"], env=self.env, stdout=open(self.path, "w"),
                                  stderr=subprocess.STDOUT)

    def cli(self, *args, must=True):
        r = subprocess.run([self.bin + "deskweave", *args], env=self.env, capture_output=True, text=True, timeout=30)
        if must and r.returncode:
            raise RuntimeError("%s: %s %s" % (args, r.stdout, r.stderr))
        return r.stdout

    def lines(self):
        return open(self.path, errors="replace").read().splitlines()

    def count(self, text):
        return sum(text in line for line in self.lines())

    def device(self, field):
        devices = json.loads(self.cli("devices", "--json", must=False) or "[]")
        return devices[0].get(field) if devices else None


def windows():
    return js("global.get_window_actors().map(a => { const w = a.meta_window, r = w.get_frame_rect();"
              " return [w.title, w.get_wm_class(), r.x, r.y, r.width, r.height]; })")


def answer_portal(name, known):
    """Waits for a new window and says yes."""
    new = lambda: [w for w in windows() if w[:2] not in known]
    if not wait("a question of the portal", new, 15, must=False):
        log("no question:", name)
        shot("portal-none-" + name)
        return
    pump(1)
    log("portal:", name, new())
    shot("portal-" + name)
    _t, _c, x, y, w, _h = new()[-1]
    # The switch, then "Share" at the right end of the title bar.
    for at in ((x + w - 80, y + (157 if "Remote" in _t else 123)), (x + w - 40, y + 24)):
        mouse.to(*at)
        mouse.button(True)
        mouse.button(False)
        pump(0.5)
    pump(1)
    shot("portal-%s-after" % name)
    log("windows left:", len(new()))


def pair(version, may_inject):
    a = Daemon(version, "A", 1816 if version == "before" else 1826,
               dict(WAYLAND_DISPLAY="wayland-try", DISPLAY=x11_name))
    b = Daemon(version, "B", 1817 if version == "before" else 1827, dict(DISPLAY=":77", XDG_SESSION_TYPE="x11"))
    b.env.pop("WAYLAND_DISPLAY", None)
    pump(1)
    a.cli("connect", "127.0.0.1:%d" % b.port)
    wait("a link", lambda: a.device("connected") and b.device("connected"), 10)
    ida, idb = b.device("device_id") or b.device("id"), a.device("device_id") or a.device("id")
    a.cli("pair", idb)
    wait("the question", lambda: b.device("pair_state") == "requested_by_peer", 10)
    b.cli("accept", ida)
    wait("paired", lambda: a.device("paired") and b.device("paired"), 10)
    known = [w[:2] for w in windows()]
    b.cli("allow", ida, "be-controlled")
    a.cli("kvm", "place", idb, "right", must=False)
    if may_inject:
        p = subprocess.Popen([a.bin + "deskweave", "allow", idb, "be-controlled"], env=a.env,
                             stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        answer_portal(version + "-inject", known)
        p.wait(30)
    p = subprocess.Popen([a.bin + "deskweave", "allow", idb, "control"], env=a.env,
                         stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    answer_portal(version + "-capture", known)
    p.wait(30)
    pump(1)
    for _ in range(5):
        if a.device("connected") and b.device("connected"):
            break
        a.cli("connect", "127.0.0.1:%d" % b.port, must=False)
        pump(1)
    a.cli("kvm", "place", idb, "right")
    pump(0.5)
    log(version, "status:", " | ".join(a.cli("kvm").split("\n")))
    return a, b


def drag_window():
    place("target", 500, 300)
    x, y, w, _h = frame("target")
    mouse.to(x + w // 2 - 60, y + 20)
    mouse.button(True)
    for _ in range(6):
        mouse.by(10, 5)
        pump(0.02)


def fresh(app):
    """Nothing is marked: a press on marked text would drag it."""
    place(app.name, 60, 60)
    x, y, _w, _h = frame(app.name)
    mouse.to(x + 200, y + 200)
    mouse.button(True)
    mouse.button(False)
    pump(0.5)
    mark_text(app)


KINDS = {
    "file": lambda: start_drag(source),
    "text": lambda: start_drag(text, lambda r: r != "timeout"),
    "window": drag_window,
    "marking": lambda: fresh(marks),
    "scroll bar": lambda: scroll_bar(marks),
    "marking in an X11 program": lambda: fresh(x11marks),
    "file of an X11 program": lambda: start_drag(x11),
}
if NO_X:
    KINDS = {k: v for k, v in KINDS.items() if "X11" not in k}


def xwaylands():
    return subprocess.run(["pgrep", "-c", "-x", "Xwayland"], capture_output=True, text=True).stdout.strip()


def hangs(kind):
    """No button is held. Does the pointer still hold something?"""
    if kind == "window":
        mouse.to(1000, 500)
        at = frame("target")
        mouse.to(900, 400)
        return frame("target") != at
    if "marking" in kind:
        return still(x11marks if "X11" in kind else marks, "marked")
    if kind == "scroll bar":
        return still(marks, "scrolled")
    mouse.to(1000, 650)
    if "X11" in kind:
        return False  # XWayland does not know it; the next click tells
    if NO_X:
        app = {"file": source, "text": text}[kind]
        return app.count("drag-begin") > app.count("drag-end")
    return lister.ask("TARGETS", quiet=True) is not None or bool(lister.d.screen().root.query_pointer().mask & 0x700)


def arrange():
    place("source", 60, 60)
    place("text", 440, 20)
    place("marks", 440, 330)
    if not NO_X:
        place("x11", 60, 420)
        place("x11marks", 60, 60)
    js("(() => { for (const t of ['x11marks', 'marks', 'source']) global.get_window_actors().map(a => a.meta_window)"
       ".find(w => w.title === t)?.raise(); return 1; })()")
    # A window that was let go at the edge fills half the screen.
    js("(() => { const w = global.get_window_actors().map(a => a.meta_window).find(w => w.title === 'target');"
       "w.unmaximize(3); w.move_resize_frame(true, 820, 40, 360, 260); return 1; })()")
    pump(0.2)
    if frame("target")[:2] != [820, 40]:
        log("target is at", frame("target"))


def at_edge():
    wait("the edge", lambda: mouse.where()[0] >= 1277, 4)


def go_home(a):
    if a.count("kvm: driving") > a.count("the pointer is back"):
        for down in (True, False, True, False):
            mouse.do("NotifyKeyboardKeycode", "(ub)", (100, down))
            pump(0.03)
        wait("home", lambda: a.count("kvm: driving") == a.count("the pointer is back"), 3)


def one(a, kind, when):
    app = marks if kind in ("marking", "scroll bar") else x11marks or marks
    KINDS[kind]()
    crossed, drops, presses = a.count("kvm: driving"), target.count("DROP"), app.count("raw-press")
    mouse.keep_pushing()
    at_edge()
    pump({"early": 0.08, "late": 0.6, "at rest": 0.3}[when])
    if when == "at rest":
        mouse.stop()
        pump(0.3)
    out = a.count("kvm: driving") > crossed
    at, fixed = mouse.where(), a.count("home still holds")
    mouse.button(False)
    pump(0.1)
    mouse.stop()
    pump(0.4)
    home = a.count("kvm: driving") == a.count("the pointer is back")
    go_home(a)
    pump(0.4)
    dropped = target.count("DROP") > drops
    log("   pointer let go at", at, "| repairs", a.count("home still holds") - fixed,
        "| gave up", a.count("did not take the input again"))
    hung = hangs(kind)
    pressed = app.count("raw-press") > presses
    mouse.to(*middle("target"))
    drops = target.count("DROP")
    mouse.button(True)
    mouse.button(False)
    pump(0.15)
    later = target.count("DROP") > drops
    hand.escape()
    pump(0.1)
    return {"crossed": out, "home by itself": home, "HANGS": hung, "dropped at once": dropped,
            "DROPPED BY THE NEXT CLICK": later, "a press reached the program": pressed}


def control(kind):
    """The same drag, let go on the empty desktop, with no edge near and no program of ours."""
    KINDS[kind]()
    mouse.to(1150, 650)
    mouse.button(False)
    pump(0.9)
    return hangs(kind)


def bare(a, times):
    ms = []
    for _ in range(times):
        mouse.to(1200, 650)
        pump(0.6)
        n, start = a.count("kvm: driving"), time.monotonic()
        mouse.keep_pushing()
        if wait("driving", lambda: a.count("kvm: driving") > n, 3, must=False):
            ms.append((time.monotonic() - start) * 1000)
        mouse.stop()
        go_home(a)
    return "%d of %d, median %.0f ms, max %.0f ms" % (len(ms), times, statistics.median(ms or [0]), max(ms or [0]))


def measure(version, may_inject, times):
    name = version + ("" if may_inject else ", may not inject")
    a, b = pair(version, may_inject)
    try:
        arrange()
        answer("e0", name + ": a bare push crosses", bare(a, 10))
        for kind in KINDS:
            for when in ("early", "late", "at rest"):
                total, broken = {}, 0
                for _ in range(times):
                    log("--", name, "|", kind, "|", when)
                    try:
                        for k, v in one(a, kind, when).items():
                            total[k] = total.get(k, 0) + v
                    except Exception as e:
                        broken += 1
                        log("BROKEN", kind, e)
                        shot("broken-%s-%s" % (version, kind.replace(" ", "-")))
                        mouse.stop()
                        mouse.button(False)
                        go_home(a)
                    clean()
                    arrange()
                seen = ", ".join("%s %d" % (k, v) for k, v in total.items() if v) or "nothing"
                answer("e1", "%s | %s, let go %s" % (name, kind, when),
                       "of %d: %s" % (times - broken, seen))
        answer("e2", name + ": a bare push crosses after all that", bare(a, 5))
        answer("e5", name + ": Xwayland processes; XWayland did not answer in time",
               "%s; %d times" % (xwaylands(), a.count("no answer in time")))
        for _ in range(0 if NO_X else 3):
            # XWayland does not see this release, and goes on to say "held".
            start_drag(x11)
            mouse.to(1150, 650)
            mouse.button(False)
            pump(0.1)
            place("source", 60, 60)
            log("XWayland:", xstate())
            answer("e4", name + ": a bare push right after a drag of an X11 program", bare(a, 1))
            log("XWayland:", xstate())
            mouse.to(*middle("x11"))
            pump(0.3)
    finally:
        for line in [l for l in a.lines() if "kvm" in l and "DEBUG" not in l][:12]:
            log("  A:", line[:160])
        for d in (a, b):
            d.p.terminate()
            d.p.wait(10)
        pump(1)


def crash():
    """Does GNOME Shell live on if the window is gone when it refuses the selection?"""
    arrange()
    start_drag(source)
    mouse.to(1150, 650)
    mouse.button(False)
    pump(1)
    log("owner:", who())
    for keep in (True, False):
        n = 0
        try:
            for n in range(1, 101):
                d = xdisplay.Display(x11_name)
                w = d.screen().root.create_window(0, 0, 1, 1, 0, 0, X.InputOnly)
                if keep:
                    d.set_close_down_mode(X.RetainTemporary)
                w.convert_selection(d.intern_atom("XdndSelection"), d.intern_atom("TARGETS"),
                                    d.intern_atom("TARGETS"), X.CurrentTime)
                d.flush()
                d.close()
                js("1")
        except Exception as e:
            log(type(e).__name__, str(e)[:100])
        pump(0.5)
        answer("e6", "asked and gone at once, the window %s" % ("stays" if keep else "goes, too"),
               "GNOME Shell %s after %d times" % ("lives" if shell.poll() is None else "has crashed", n))


PART = os.environ["PART"]
if PART == "before":
    arrange()
    for kind in KINDS:
        n = later = 0
        for _ in range(3):
            n += control(kind)
            if kind == "window":
                arrange()
            mouse.to(*middle("target"))
            drops = target.count("DROP")
            mouse.button(True)
            mouse.button(False)
            pump(0.15)
            later += target.count("DROP") > drops
            clean()
            arrange()
        answer("e3", "counter-check | %s, let go on the desktop, no program of ours" % kind,
               "of 3: hangs %d, dropped by the next click %d" % (n, later))
    measure("before", True, 3)
elif PART == "after":
    measure("after", True, 6)
elif PART == "crash":
    crash()
elif PART == "no-xwayland":
    answer("e5", "Xwayland processes at the start", xwaylands())
    measure("after", True, 6)
else:
    measure("after", False, 4)
