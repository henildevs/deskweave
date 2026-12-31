# SPDX-License-Identifier: GPL-3.0-only
"""For the tests of the desktops: two computers with Weave, and one looks at the real screen of the other one. This here says
what their apps would say. The view is on an Xvfb of its own."""
import ctypes
import glob
import json
import mmap
import os
import re
import signal
import socket
import time

from gi.repository import Gio, GLib

from desktop_test import DIR, Daemon, check, comes, lines, log, pair, start, wait
from screen_test import draws

WORDS = ["name", "more", "looking", "close", "silent", "slow", "weak", "desktop_asks", "waiting", "not_here", "screen_off"]
PINK = bytes([0x80, 0, 0xff])  # that of the rectangle


def words():
    return {name: {"width": 8, "height": 8, "dots": "/" * 43 + "="} for name in WORDS}


class App:
    """The line of the app of one computer. While `watch` lives, its app is open."""

    def __init__(self, daemon):
        self.daemon = daemon
        self.watch = self.line()
        self.say(self.watch, "watch", window=True)
        self.work = self.line()

    def line(self):
        line = socket.socket(socket.AF_UNIX)
        line.settimeout(20)
        line.connect(self.daemon.env["DESKWEAVE_RUNTIME_DIR"] + "/ctl.sock")
        return line.makefile("rw")

    def say(self, line, cmd, **args):
        line.write(json.dumps({"id": 1, "cmd": cmd, "args": args}) + "\n")
        line.flush()
        while True:  # of the first line comes also what is new
            answer = json.loads(line.readline())
            if answer.get("id") == 1:
                break
        if not answer["ok"]:
            raise RuntimeError(f"{self.daemon.name}: {cmd} {args.get('do')}: {answer}")
        return answer["result"]

    def screen(self, **args):
        return self.say(self.work, "screen", **args)

    def stage(self):
        """Or why the last one ended."""
        status = self.screen()
        return status["now"]["stage"] if status["now"] else (status["last"] or {}).get("why")


class Computer(Daemon):
    def start(self):
        # In a test it starts no `deskweave-media`.
        self.env["DESKWEAVE_TEST_MODE"] = None
        super().start()

    def media(self):
        """Its process with the picture, in `/proc`."""
        return next((path for path, parent in medias() if parent == self.process.pid), None)

    def asks(self):
        """The process beside that, which has the line to the desktop."""
        media = self.media()
        return next((path for path, parent in medias() if media == f"/proc/{parent}"), None)

    def has_both(self, path):
        """Whether both halves of the fence are around each thread of the process, and no other program can look into it."""
        def filters(path):
            return int(re.search(r"Seccomp_filters:\t(\d+)", open(path + "/status").read())[1])
        # Without those that a container has around all.
        halves = min(map(filters, glob.glob(path + "/task/*"))) - filters(f"/proc/{self.process.pid}")
        # Its files belong to root then. Where the test is root itself, there is no difference.
        return halves == 2 and os.stat(path + "/status").st_uid == 0


def medias():
    """All that run, and who has started each."""
    for path in glob.glob("/proc/[0-9]*/stat"):
        try:
            name, _, rest = open(path).read().partition(") ")
        except OSError:
            continue
        if "(deskweave-media" in name and rest[0] != "Z":
            yield os.path.dirname(path), int(rest.split()[1])


def on_a_bus():
    """The processes that have a line to the desktop's bus or to that of the system."""
    for kind in Gio.BusType.SESSION, Gio.BusType.SYSTEM:
        try:
            bus = Gio.bus_get_sync(kind)
        except GLib.Error:  # not every container has that of the system
            check("the desktop has a bus", kind == Gio.BusType.SYSTEM)
            continue
        def ask(what, args, gives):
            return bus.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", what, args,
                                 GLib.VariantType(gives), 0, 2000).unpack()[0]
        for name in ask("ListNames", None, "(as)"):
            try:
                yield f"/proc/{ask('GetConnectionUnixProcessID', GLib.Variant('(s)', (name,)), '(u)')}"
            except GLib.Error:  # it has gone meanwhile
                pass


class Pair:
    def __init__(self):
        start("view-screen", ["Xvfb", ":78", "-screen", "0", "1600x1000x24", "-nolisten", "tcp", "-fbdir", DIR])
        wait("Xvfb", lambda: os.path.exists("/tmp/.X11-unix/X78"))
        self.shown = Computer("Shown", 1891)
        self.view = Computer("View", 1892, DISPLAY=":78", WAYLAND_DISPLAY=None, XDG_SESSION_TYPE="x11")
        self.at_shown, self.at_view, self.linked = pair(self.view, self.shown)
        self.shown.cli("allow", self.at_shown, "screen-look")
        self.view.cli("allow", self.at_view, "screen-show")
        wait("link", self.linked)
        self.a, self.b = App(self.shown), App(self.view)

    def pink(self):
        """So many dots of the rectangle are in the view."""
        with open(f"{DIR}/Xvfb_screen0", "rb") as file, mmap.mmap(file.fileno(), 0, access=mmap.ACCESS_READ) as dots:
            return dots[:].count(PINK)

    def cover(self):
        """Nobody can see the view any more. Gives what takes that away."""
        x11 = ctypes.CDLL("libX11.so.6")
        x11.XOpenDisplay.restype = ctypes.c_void_p
        x11.XDefaultRootWindow.restype = x11.XCreateSimpleWindow.restype = ctypes.c_ulong
        display = ctypes.c_void_p(x11.XOpenDisplay(b":78"))
        root = ctypes.c_ulong(x11.XDefaultRootWindow(display))
        window = x11.XCreateSimpleWindow(display, root, 0, 0, 1600, 1000, 0, ctypes.c_ulong(0), ctypes.c_ulong(0))
        x11.XMapWindow(display, ctypes.c_ulong(window))
        x11.XSync(display, 0)
        return lambda: x11.XCloseDisplay(display)

    def ask(self):
        """With "Always" three looks can begin at once, and then one every 20 s. So this waits as long as the other computer says,
        as a person would. Gives when it was asked."""
        def ask():
            since = time.monotonic()
            self.b.screen(do="ask", id=self.at_view, scale=1.0, words=words())
            wait("answer", lambda: self.b.stage() != "asked")
            return since, self.b.screen()
        since, status = ask()
        last = status["last"] or {}
        if status["now"] is None and last.get("why") == "closed" and last.get("again"):
            log(f"      it can ask again in {last['again']} s")
            check("nobody waits longer than that", last["again"] <= 20)
            time.sleep(last["again"])
            since, _ = ask()
        return since

    def look(self, ours, desktop=None):
        """Looks. `ours`: the answer in Weave, `None` if nothing asks. `desktop`: how to answer that. Gives the seconds from the
        last answer to the picture."""
        wait("rest", lambda: self.a.screen()["now"] is None and self.b.screen()["now"] is None)
        before = self.was_asked()
        since = self.ask()
        if ours:
            wait("question", lambda: self.a.stage() == "question")
            number = self.a.screen()["now"]["number"]
            self.a.screen(do="shown", id=self.at_shown, number=number)
            time.sleep(0.7)
            check("before the yes nothing of ours can ask the desktop", self.was_asked() == before and not self.shown.media())
            since = time.monotonic()
            self.a.screen(do=ours, id=self.at_shown, number=number)
        if desktop:
            # The service holds the mouse of the other computers for so long.
            wait("the word that the desktop asks", lambda: self.was_asked() == before + 1)
            both = [self.shown.has_both(path) for path in (self.shown.media(), self.shown.asks())]
            check("the whole fence is there while the desktop asks", both == [True] * 2, both)
            self.is_the_line_elsewhere()
            desktop()
            since = time.monotonic()
        return since

    def is_the_line_elsewhere(self):
        on = set(on_a_bus())
        check("only the part that asks has a line to a bus", self.shown.asks() in on and self.shown.media() not in on, on)

    def was_asked(self):
        return lines("Shown", "screen: the desktop asks: true")

    def has(self, word):
        """For whoever answers."""
        return self.pink() > 0 if word == "picture" else self.a.screen()["now"] is None

    def shows(self, area, limit=8):
        return comes(lambda: self.pink() >= area * 0.9, limit)

    def over(self, why, sign):
        check(f"it ends: {why}", comes(lambda: self.a.stage() == why, 3), self.a.stage())
        # Only the person in front of the screen is told what it was exactly.
        check("and for whoever looks", comes(lambda: self.b.stage() == why, 3), self.b.stage())
        self.is_gone(sign)

    def is_gone(self, sign):
        check("all programs are gone", comes(lambda: not list(medias()), 1.5), list(medias()))
        # GNOME shows it for five seconds at least, also if somebody has looked for less.
        check("the sign is gone", comes(lambda: not sign(), 6))

    def token(self):
        """What is saved for "Always". `None`: nothing is."""
        for path in glob.glob(f"{DIR}/Shown/**/*.json", recursive=True):
            for device in find(json.load(open(path)), "alwaysSees"):
                return device
        return None


def find(value, name):
    if isinstance(value, dict):
        yield from ([value[name]] if name in value else [])
    for inside in value.values() if isinstance(value, dict) else value if isinstance(value, list) else []:
        yield from find(inside, name)


def hidden(both, hide):
    """The view stands on the desktop that it shows. It does so without a question, which would be among the others there."""
    both.view.process.kill()
    both.view.process.wait()
    both.view.env.update(DISPLAY=os.environ.get("DISPLAY"), WAYLAND_DISPLAY=os.environ["WAYLAND_DISPLAY"], XDG_SESSION_TYPE="wayland")
    both.view.start()
    both.b = App(both.view)
    wait("link", both.linked)
    both.look(None)
    # Both all the time: the service closes a line after 30 s without a word.
    stages = lambda: [both.a.stage(), both.b.stage()]
    wait("the view", lambda: stages()[1] == "on")
    # An app stands over all of it: after 10 s at the latest a drawing is without an answer. Then it is away, and back under the app.
    hide("covered")
    check("a covered view goes on", not comes(lambda: stages()[1] != "on", 12), stages())
    hide("workspace")
    time.sleep(3)
    hide(None)
    # That is longer than the 30 s and what it takes to notice.
    check("and when it was away for a moment, too", not comes(lambda: stages()[1] != "on", 36), stages())
    hide("minimised")
    since = time.monotonic()
    # 30 s after it is noticed: at rest it draws every 10 s, and waits 3 s for the answer.
    check("a view that nobody can see ends", comes(lambda: stages()[1] == "hidden", 50), stages())
    log(f"      after {time.monotonic() - since:.0f} s")
    check("and the other end hears why", comes(lambda: stages()[0] == "hidden", 3), stages())


def look(answer, rectangle, sign, stop, lock, hide=None):
    """`answer(both, True)` says yes to the desktop. `sign()`: whether its sign is there, and `stop()` uses it.
    Without `lock` the desktop cannot be locked here. `hide("workspace")`, `hide("minimised")` and `hide(None)` move the view, and `hide("covered")` puts another app over it."""
    both = Pair()
    # A large screen is shown smaller, but here never as small as half of it.
    area = 80 * 50 // 4
    rectangle(30, 30, 80, 50)

    def begins(ours, asks):
        since = both.look(ours, (lambda: answer(both, True)) if asks else None)
        check("the picture is there", both.shows(area), (both.a.stage(), both.b.stage(), both.pink()))
        log(f"      {time.monotonic() - since:.2f} s after the last answer")
        check("the desktop has its sign", comes(sign, 2))
        ends = (both.shown, both.shown.media()), (both.shown, both.shown.asks()), (both.view, both.view.media())
        check("the whole fence is around all three", [of.has_both(path) for of, path in ends] == [True] * 3)
        both.is_the_line_elsewhere()

    def closes(is_short=False):
        both.b.screen(do="close", id=both.at_view, number=both.b.screen()["now"]["number"])
        ours = lambda: both.a.screen().get("sign")
        if is_short:
            is_there = comes(lambda: both.a.stage() == "closed", 3) and (ours() or {}).get("device") == both.at_shown
            check("our own sign stays for a moment", is_there, both.a.screen())
        both.over("closed", sign)
        if is_short:
            check("and goes by itself", comes(lambda: not ours(), 6))

    def again():
        """The service is killed, and comes back."""
        both.shown.process.kill()
        both.is_gone(sign)
        both.shown.process.wait()
        both.shown.start()
        both.a = App(both.shown)
        wait("link", both.linked)

    begins("once", True)
    closes(is_short=True)
    check('"Once" leaves nothing', both.token() is None)
    if lock:
        # The question goes with it: nobody can say yes to it after that.
        both.look("once", lambda: lock(True))
        both.over("locked", sign)
        lock(False)
        time.sleep(2)
    begins("always", True)
    first = both.token()
    check('"Always" has a token', bool(first))
    closes()
    begins(None, False)
    programs, before = (both.shown.media(), both.view.media()), both.pink()
    check("the desktop draws for it", draws("deskweave-media"))
    uncover = both.cover()
    rectangle(30, 30, 120, 50)
    check("nobody can see the view: the desktop draws no more", comes(lambda: not draws("deskweave-media"), 3))
    uncover()
    check("a new picture comes after that", both.shows(before * 5 // 4))
    check("from the same programs", programs == (both.shown.media(), both.view.media()))
    rectangle(30, 30, 80, 50)
    closes()
    tokens = {first, both.token()}
    begins(None, False)
    again()
    tokens.add(both.token())
    # A new service has counted none, so three looks can begin at once with "Always". The fourth has to wait. They are short: 20 s
    # after the first one it could begin again, also on a slow machine.
    for _ in range(3):
        both.look(None)
        check("the picture is there", both.shows(area), (both.a.stage(), both.b.stage(), both.pink()))
        both.b.screen(do="close", id=both.at_view, number=both.b.screen()["now"]["number"])
    wait("rest", lambda: both.a.screen()["now"] is None and both.b.screen()["now"] is None)
    both.b.screen(do="ask", id=both.at_view, scale=1.0, words=words())
    check("the fourth is refused", comes(lambda: both.b.screen()["now"] is None, 3) and both.b.stage() == "closed", both.b.screen())
    left = (both.b.screen()["last"] or {}).get("again")
    check("for 20 s at most, and no program runs", left is not None and 0 < left <= 20 and not list(medias()), left)
    again()

    def unseen():
        """What the desktop says is heard, too, while nobody can see the view."""
        uncover = both.cover()
        # It takes a change to notice that nobody fetches the pictures.
        rectangle(30, 30, 120, 50)
        wait("rest at the desktop", lambda: not draws("deskweave-media"))
        return lambda: (uncover(), rectangle(30, 30, 80, 50))
    for sees in (None, unseen) if lock else ():
        begins(None, False)
        uncover = sees and sees()
        lock(True)
        both.over("locked", sign)
        if uncover:
            uncover()
        lock(False)
        # Nothing begins sooner after a lock.
        time.sleep(2)
        check("after a lock nobody has to answer again", bool(both.token()))

    def kills(one, sees=None):
        """Neither of the two stays without the other."""
        begins(None, False)
        uncover = sees and sees()
        os.kill(int(one().rpartition("/")[2]), signal.SIGKILL)
        both.over("broken", sign)
        if uncover:
            uncover()
    kills(both.shown.asks)
    begins(None, False)
    stop()
    both.over("stopped", sign)
    check("who stops it at the desktop's sign has stopped it here", comes(lambda: both.token() is None, 2))
    again()
    both.look("always", lambda: answer(both, False))
    both.over("permission", sign)
    check("a no to the desktop is a no here", comes(lambda: both.token() is None, 2))
    # Nobody says yes in Weave: whoever looks has gone, or the answer is no.
    for goes in True, False:
        again()
        before = both.was_asked()
        if goes:
            both.b.screen(do="ask", id=both.at_view, scale=1.0, words=words())
            wait("question", lambda: both.a.stage() == "question")
            both.b.screen(do="close", id=both.at_view, number=both.b.screen()["now"]["number"])
        else:
            both.look("no")
        check("without a yes in Weave the desktop asks nobody", not comes(lambda: both.shown.media() or both.was_asked() > before, 2))
    # After a no it asks nobody for a while, but that is gone then. The rest of the looks is here, as a new service counts them anew.
    again()
    begins("always", True)
    closes()
    kills(both.shown.media)
    kills(both.shown.asks, unseen)
    if hide:
        hidden(both, hide)
    for name in "Shown", "View":
        check("no token is in the log", not any(token and lines(name, token) for token in tokens))
