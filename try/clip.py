"""Does GNOME Shell live on if a program asks for the clipboard and is gone before the answer?"""
import json, os, random, signal, socket, subprocess, sys, time
from gi.repository import Gio, GLib
from Xlib import X, display as xdisplay
from Xlib.protocol import request

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = "/tmp/try/out"
CLIP = HERE + "/../bins/clip"
PART = os.environ["PART"]
start = time.monotonic()
answers, crashes, logs = [], 0, 0


def log(*a):
    print("%9.1f" % ((time.monotonic() - start) * 1000), *a, flush=True)


def answer(*a):
    answers.append("ANSWER " + " | ".join(map(str, a)))
    log(answers[-1])


bus = Gio.bus_get_sync(Gio.BusType.SESSION)


def call(name, path, iface, method, sig=None, args=()):
    return bus.call_sync(name, path, iface, method, GLib.Variant(sig, args) if sig else None, None, 0, 10000, None).unpack()


def js(code):
    ok, text = call("org.gnome.Shell", "/org/gnome/Shell", "org.gnome.Shell", "Eval", "(s)", (code,))
    if not ok:
        raise RuntimeError("Eval: " + text)
    return json.loads(text) if text else None


class Shell:
    def __init__(self):
        global logs
        logs += 1
        self.path = "%s/shell-%d.log" % (OUT, logs)
        self.p = subprocess.Popen(["gnome-shell", "--headless", "--wayland", "--unsafe-mode", "--virtual-monitor", "1280x720",
                                   "--wayland-display", "wayland-try"], stdout=open(self.path, "w"), stderr=subprocess.STDOUT)
        for _ in range(300):
            time.sleep(0.1)
            try:
                js("1")
                break
            except Exception:
                pass
        call("org.gnome.Shell", "/org/gnome/Shell", "org.freedesktop.DBus.Properties", "Set", "(ssv)",
             ("org.gnome.Shell", "OverviewActive", GLib.Variant("b", False)))
        self.x = js("imports.gi.GLib.getenv('DISPLAY')")
        os.environ["XAUTHORITY"] = js("imports.gi.GLib.getenv('XAUTHORITY')") or ""
        # Without a keyboard no program has the focus, and none may set the clipboard.
        path = call("org.gnome.Mutter.RemoteDesktop", "/org/gnome/Mutter/RemoteDesktop", "org.gnome.Mutter.RemoteDesktop",
                    "CreateSession")[0]
        session = "org.gnome.Mutter.RemoteDesktop.Session"
        call("org.gnome.Mutter.RemoteDesktop", path, session, "Start")
        for down in (True, False):
            call("org.gnome.Mutter.RemoteDesktop", path, session, "NotifyKeyboardKeycode", "(ub)", (42, down))
        # Always one program, as in a session where XWayland has something to do.
        self.d = xdisplay.Display(self.x)
        self.lives = True

    def alive(self):
        if self.lives:
            try:
                js("1")
            except Exception:
                time.sleep(1)
            self.lives = self.p.poll() is None
        return self.lives

    def bad_window(self):
        return open(self.path, errors="replace").read().count("BadWindow")

    def end(self):
        if self.p.poll() is None:
            self.p.kill()
        self.p.wait()


class Owner:
    """A Wayland program that has copied something."""

    def __init__(self, shell, data, kind=None):
        env = dict(os.environ, WAYLAND_DISPLAY="wayland-try")
        self.p = subprocess.Popen(["wl-copy", "--foreground"] + (["--type", kind] if kind else []), env=env, stdin=subprocess.PIPE)
        self.p.stdin.write(data)
        self.p.stdin.close()
        time.sleep(0.7)

    def end(self):
        self.p.send_signal(signal.SIGCONT)
        self.p.kill()
        self.p.wait()


def targets(shell):
    """Asks properly. The names that are offered, or None if it is refused."""
    d = xdisplay.Display(shell.x)
    w = d.screen().root.create_window(0, 0, 1, 1, 0, 0, X.InputOnly)
    a, t = d.intern_atom("CLIPBOARD"), d.intern_atom("TARGETS")
    owner = d.get_selection_owner(a)
    w.convert_selection(a, t, t, X.CurrentTime)
    d.flush()
    names = "no answer"
    end = time.monotonic() + 2
    while time.monotonic() < end:
        if d.pending_events():
            e = d.next_event()
            if e.type == X.SelectionNotify:
                p = e.property and w.get_full_property(t, X.AnyPropertyType)
                names = [d.get_atom_name(n) for n in p.value] if p else None
                break
        else:
            time.sleep(0.005)
    d.close()
    return names, bool(owner)


def ask_and_go(shell, selection, target, end):
    """The smallest program that asks as the daemon does."""
    pid = os.fork()
    if pid:
        os.waitpid(pid, 0)
        return
    try:
        d = xdisplay.Display(shell.x)
        w = d.screen().root.create_window(0, 0, 1, 1, 0, 0, X.InputOnly)
        w.convert_selection(d.intern_atom(selection), d.intern_atom(target), d.intern_atom("DESKWEAVE_TRY"), X.CurrentTime)
        d.flush()
        if end == "stop":
            w.destroy()
            d.close()
        elif end == "kill":
            os.kill(os.getpid(), signal.SIGKILL)
        else:
            d.display.socket.shutdown(socket.SHUT_RDWR)
    finally:
        os._exit(0)


def measure(shell, name, times, once):
    n = 0
    for n in range(1, times + 1):
        try:
            once()
        except Exception as e:
            log(type(e).__name__, str(e)[:120])
        if not shell.alive():
            break
    time.sleep(0.5)
    answer(name, "%s after %d times, BadWindow in its log %d" % ("lives" if shell.alive() else "CRASHED", n, shell.bad_window()))
    return shell.alive()


SMALL, LARGE = b"hello", b"large text " * 500000
IMAGE = b"\x89PNG\r\n\x1a\n" + bytes(300000)
ENDS = ("stop", "kill", "lost")
OWNERS = {"small text": (SMALL, None, "UTF8_STRING"), "large text": (LARGE, None, "UTF8_STRING"),
          "image": (IMAGE, "image/png", "image/png"), "slow owner": (LARGE, None, "UTF8_STRING")}


def accepted():
    shell = Shell()
    for name, (data, kind, target) in OWNERS.items():
        for end in ENDS:
            for ask in ("TARGETS", target):
                if not shell.alive():
                    shell.end()
                    shell = Shell()
                owner = Owner(shell, data, kind)
                offered = targets(shell)
                if name == "slow owner":
                    owner.p.send_signal(signal.SIGSTOP)
                measure(shell, "accepted | %s, %s, %s | offers %s" % (name, ask, end, offered[0] and len(offered[0])), 100,
                        lambda: ask_and_go(shell, "CLIPBOARD", ask, end))
                owner.p.send_signal(signal.SIGCONT)
                time.sleep(1)
                if name == "slow owner":
                    answer("accepted | slow owner, %s, %s, after it goes on" % (ask, end),
                           "lives" if shell.alive() else "CRASHED")
                owner.end()
    shell.end()


def refused():
    for end in ENDS:
        for what in ("text for an image", "nothing is offered", "a drag that is over"):
            shell = Shell()
            owner = None
            if what == "text for an image":
                owner = Owner(shell, IMAGE, "image/png")
                ask = ("CLIPBOARD", "UTF8_STRING")
            elif what == "nothing is offered":
                clear(shell)
                ask = ("CLIPBOARD", "TARGETS")
            else:
                js("(() => { const {Meta, GLib} = imports.gi; const s = global.display.get_selection();"
                   "const m = Meta.SelectionSourceMemory.new('text/plain', new GLib.Bytes([65]));"
                   "s.set_owner(Meta.SelectionType.SELECTION_DND, m); s.unset_owner(Meta.SelectionType.SELECTION_DND, m); return 1; })()")
                time.sleep(0.3)
                ask = ("XdndSelection", "TARGETS")
            log("offered in the clipboard, and has an owner:", targets(shell))
            measure(shell, "refused | %s, %s" % (what, end), 100, lambda: ask_and_go(shell, *ask, end))
            if owner:
                owner.end()
            shell.end()


def clear(shell):
    """An X11 program copies something, and empties the clipboard again, as password managers do."""
    a = shell.d.intern_atom("CLIPBOARD")
    w = shell.d.screen().root.create_window(0, 0, 1, 1, 0, 0, X.InputOnly)
    w.set_selection_owner(a, X.CurrentTime)
    shell.d.sync()
    time.sleep(0.15)
    while shell.d.pending_events():
        e = shell.d.next_event()
        if e.type == X.SelectionRequest:
            from Xlib.protocol import event
            t = shell.d.intern_atom
            e.requestor.change_property(e.property, t("ATOM"), 32, [t("UTF8_STRING")])
            e.requestor.send_event(event.SelectionNotify(time=e.time, requestor=e.requestor, selection=e.selection,
                                                         target=e.target, property=e.property))
    shell.d.sync()
    time.sleep(0.15)
    shell.d.set_selection_owner(X.NONE, a, X.CurrentTime) if hasattr(shell.d, "set_selection_owner") else none_owner(shell, a)
    shell.d.sync()
    w.destroy()
    shell.d.sync()


def none_owner(shell, a):
    request.SetSelectionOwner(display=shell.d.display, window=X.NONE, selection=a, time=X.CurrentTime)


def copy(kind, size):
    js("(() => { const {Meta, GLib} = imports.gi; global.display.get_selection().set_owner(Meta.SelectionType.SELECTION_CLIPBOARD,"
       "Meta.SelectionSourceMemory.new(%s, new GLib.Bytes(new Uint8Array(%d).fill(65)))); return 1; })()" % (json.dumps(kind), size))


SET = ("const {Meta, GLib} = imports.gi; const s = global.display.get_selection(), c = Meta.SelectionType.SELECTION_CLIPBOARD;"
       "const put = (kind, n) => s.set_owner(c, Meta.SelectionSourceMemory.new(kind, new GLib.Bytes(new Uint8Array(n).fill(65))));")


def refusals():
    """The clipboard of the daemon, when GNOME refuses what it asks: is that possible, and does it matter?"""
    ways = {
        # What was offered is gone when it is asked for. A program that copies twice does this.
        "text, then an image": lambda: js("(() => { %s put('text/plain;charset=utf-8', 5);"
                                          "GLib.timeout_add(0, %d, () => { put('image/png', 9); return false; }); return 1; })()"
                                          % (SET, random.randrange(3))),
        "a source without types": lambda: js("(() => { %s s.set_owner(c, new Meta.SelectionSourceMemory()); return 1; })()" % SET),
    }
    for name, change in ways.items():
        for end in ("none", "stop", "kill"):
            shell = Shell()
            said = {}

            def once():
                env = dict(os.environ, DISPLAY=shell.x)
                env.pop("WAYLAND_DISPLAY", None)
                p = subprocess.Popen([CLIP], env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
                p.stdout.readline()
                # From here on it may end at any moment.
                wait = 0.2 if end == "none" else random.random() * 0.006
                pid = os.fork()
                if not pid:
                    time.sleep(wait)
                    if end == "kill":
                        os.kill(p.pid, signal.SIGKILL)
                    os._exit(0)
                change()
                os.waitpid(pid, 0)
                p.stdin.close()
                p.wait()
                s = p.stdout.read().replace("\n", "; ")
                said[s] = said.get(s, 0) + 1
                if sum(said.values()) % 50 == 0:
                    # What ended in the middle of a read stays in the X server, which has room for 256.
                    time.sleep(0.05)
                    request.KillClient(display=shell.d.display, resource=0)
                    shell.d.sync()

            if name.startswith("a source"):
                change()
                time.sleep(0.3)
                log("offered, and has an owner:", targets(shell))
            measure(shell, "refusals | %s, %s" % (name, end), 20 if end == "none" else 600, once)
            log("   it said:", said)
            shell.end()


def real():
    """The clipboard of the daemon itself, ended at any moment after something was copied."""
    shell = Shell()
    changes = {"small text": lambda: copy("text/plain;charset=utf-8", 5 + random.randrange(9)),
               "large text": lambda: copy("text/plain;charset=utf-8", 4000000),
               "image": lambda: copy("image/png", 300000), "emptied": lambda: clear(shell)}
    for name, change in changes.items():
        for end in ("none", "stop", "kill"):
            said = []

            def once():
                env = dict(os.environ, DISPLAY=shell.x)
                env.pop("WAYLAND_DISPLAY", None)
                p = subprocess.Popen([CLIP], env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
                p.stdout.readline()
                if end == "none":
                    change()
                    time.sleep(0.3)
                else:
                    change()
                    time.sleep(random.random() * 0.004)
                if end == "kill":
                    p.kill()
                else:
                    p.stdin.close()
                p.wait()
                said.append(p.stdout.read().replace("\n", "; "))

            if not shell.alive():
                shell.end()
                shell = Shell()
            measure(shell, "real | %s, %s" % (name, end), 5 if end == "none" else 150, once)
            log("   it said:", sorted(set(said))[:4])
    shell.end()


try:
    {"accepted": accepted, "refused": refused, "real": real, "refusals": refusals}[PART]()
except Exception:
    import traceback
    traceback.print_exc()
    answers.append("BROKEN before the end")
print("\n".join(["", "SUMMARY"] + answers), flush=True)
sys.exit(any(a.startswith("BROKEN") for a in answers))
