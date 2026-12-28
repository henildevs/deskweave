# SPDX-License-Identifier: GPL-3.0-only
"""Run by kde-desktop-test.sh, which says what this is."""
import ctypes
import os
import socket
import struct
import subprocess
import sys
import time

from desktop_test import (FAR_HEIGHT, Daemon, FarMouse, check, comes, driving, far_screen, lines, pair, run, start, takes_back,
                          used_at_the_edge, wait)

HEIGHT = 720
ENTER, ESCAPE, TAB, SPACE, SHIFT, META, A = 28, 1, 15, 57, 42, 125, 30
BACKEND, PORTAL = "xdg-desktop-portal-kde", "/xdg-desktop-portal( |$)"


class Hand:
    """The mouse and the keyboard of the user, through KWin's protocol for tests (`org_kde_kwin_fake_input`)."""

    def __init__(self, path):
        self.socket = socket.socket(socket.AF_UNIX)
        self.socket.settimeout(10)
        self.socket.connect(path)
        self.next = 3
        self.send(1, 1, struct.pack("=I", 2))  # get_registry
        self.fake = None
        self.settle()
        if not self.fake:
            raise RuntimeError("KWin has no fake input")
        self.send(self.fake, 0, self.text("test") + self.text("test"))
        self.settle()

    @staticmethod
    def text(text):
        data = text.encode() + b"\0"
        return struct.pack("=I", len(data)) + data + bytes(-len(data) % 4)

    def send(self, to, what, data=b""):
        self.socket.sendall(struct.pack("=II", to, (8 + len(data)) << 16 | what) + data)

    def read(self, size):
        data = b""
        while len(data) < size:
            more = self.socket.recv(size - len(data))
            if not more:
                raise RuntimeError("KWin has ended")
            data += more
        return data

    def settle(self):
        """Until KWin has done all that was sent."""
        done, self.next = self.next, self.next + 1
        self.send(1, 0, struct.pack("=I", done))
        while True:
            source, what = struct.unpack("=II", self.read(8))
            data = self.read((what >> 16) - 8)
            if source == done:
                return
            if source == 1 and not what & 0xffff:
                raise RuntimeError(f"KWin: {data}")
            if source == 2 and b"org_kde_kwin_fake_input\0" in data:
                self.fake, self.next = self.next, self.next + 1
                name, version = data[:4], min(4, struct.unpack("=I", data[-4:])[0])
                self.send(2, 0, name + self.text("org_kde_kwin_fake_input") + struct.pack("=II", version, self.fake))

    def by(self, dx, dy):
        self.send(self.fake, 1, struct.pack("=ii", int(dx * 256), int(dy * 256)))
        self.settle()

    def to(self, x, y):
        self.send(self.fake, 9, struct.pack("=ii", int(x * 256), int(y * 256)))
        self.settle()

    def button(self, down):
        self.send(self.fake, 2, struct.pack("=II", 272, down))
        self.settle()

    def wheel(self):
        self.send(self.fake, 3, struct.pack("=Ii", 0, 15 * 256))
        self.settle()

    def key(self, code, down):
        self.send(self.fake, 10, struct.pack("=II", code, down))
        self.settle()

    def keys(self, *codes):
        """Presses them, and lets them go again."""
        for down, order in (1, codes), (0, reversed(codes)):
            for code in order:
                self.send(self.fake, 10, struct.pack("=II", code, down))
            self.settle()
            time.sleep(0.03)

    def button(self, down):
        self.send(self.fake, 2, struct.pack("=II", 0x110, down))
        self.settle()

    def push(self, dx, condition, limit):
        def pushed():
            self.by(dx, 0)
            return condition()
        return comes(pushed, limit)


def capture(daemon):
    return daemon.cli("kvm").partition("capture ")[2].splitlines()[0]


def saved(daemon):
    path = daemon.env["DESKWEAVE_DATA_DIR"] + "/capture.token"
    if not os.path.exists(path):
        return ""
    with open(path) as f:
        return f.read()


def answers(keys, condition):
    """Presses them until KDE's question is answered: it takes the keyboard when it is drawn."""
    def answered():
        for key in keys:
            hand.keys(key)
        time.sleep(0.5)
        return condition()
    wait("end of the question of KDE", answered, 40)


def is_at(far, height):
    return abs(far.where() - height) < 0.01


def cross(far, y):
    """The pointer goes over. Returns where it came in at the other computer."""
    hand.to(1200, y)
    time.sleep(0.6)  # the time after which a new push begins
    if not hand.push(4, driving, 3):
        return None
    comes(lambda: is_at(far, y / (HEIGHT - 1)), 2)
    return far.where()


def heights(far, y, down):
    came = cross(far, y)
    left = y / (HEIGHT - 1)
    check("it comes in where it left", came is not None and abs(came - left) < 0.01, f"{left:.3f} {came}")
    time.sleep(0.6)  # the edge back is closed for a moment after the pointer came
    for _ in range(10):
        hand.by(1, down / 10)
    left += down / (FAR_HEIGHT - 1)
    wait("the whole motion there", lambda: is_at(far, left))
    check("it comes home", hand.push(-4, lambda: not driving(), 5))
    # Over again at once: where it comes in now is where it came home.
    time.sleep(0.6)
    again = hand.push(4, driving, 3)
    check("at the height where it left the other computer", again and comes(lambda: is_at(far, left), 2), f"{left:.3f} {far.where():.3f}")
    time.sleep(0.6)
    check("and home again", hand.push(-4, lambda: not driving(), 5))


def enter(far):
    """The other computer controls this one now."""
    entered = lines("A", "kvm: entered route")
    # After a hand here ended it, it has to wait.
    far.push(-20, lambda: lines("A", "kvm: entered route") > entered)
    for _ in range(5):
        far.by(-20, 0)


def visitor(far):
    """A hand here pushes at the edge that leads to the computer that controls this one."""
    enter(far)
    check("a hand here leads the pointer away", cross(far, 300) is not None and comes(lambda: not driving("B"), 5))
    time.sleep(0.6)
    check("and it comes home", hand.push(-4, lambda: not driving(), 5))


class Window:
    """A small one of a program under XWayland, wherever KDE puts it. It knows whether KDE has told it that a button was let go."""

    def __init__(self):
        wait("XWayland", self.displays)
        self.x = ctypes.CDLL("libX11.so.6")
        for name in "XOpenDisplay", "XDefaultRootWindow", "XCreateSimpleWindow":
            getattr(self.x, name).restype = ctypes.c_void_p
        self.display = ctypes.c_void_p(self.x.XOpenDisplay(self.displays()[0].encode()))
        root = ctypes.c_void_p(self.x.XDefaultRootWindow(self.display))
        self.id = ctypes.c_void_p(self.x.XCreateSimpleWindow(self.display, root, 0, 0, 200, 200, 0, 0, 0))
        self.x.XSelectInput(self.display, self.id, 1 << 2 | 1 << 3)  # the button is pressed, and let go
        self.x.XMapWindow(self.display, self.id)
        self.root = root

    def middle(self):
        x, y, child = ctypes.c_int(), ctypes.c_int(), ctypes.c_ulong()
        self.x.XTranslateCoordinates(self.display, self.id, self.root, 100, 100, *map(ctypes.byref, (x, y, child)))
        return x.value, y.value

    @staticmethod
    def displays():
        # KWin also makes a second one, where nobody answers.
        return sorted(":" + name[1:] for name in os.listdir("/tmp/.X11-unix") if name != "X77" and name[1:].isdigit())

    def holds(self):
        root, child, at, state = ctypes.c_ulong(), ctypes.c_ulong(), ctypes.c_int(), ctypes.c_uint()
        self.x.XQueryPointer(self.display, self.id, ctypes.byref(root), ctypes.byref(child), *[ctypes.byref(at)] * 4, ctypes.byref(state))
        return bool(state.value & 1 << 8)


def held_button():
    """What is held goes over with the pointer, and is let go at home."""
    window = Window()

    def takes():
        hand.to(*window.middle())
        hand.button(True)
        return comes(window.holds, 0.5) or hand.button(False)

    def knows():
        x, y = window.middle()
        hand.to(x + 1, y)
        hand.to(x, y)
        return not window.holds()

    for _ in range(3):
        wait("the window holds the button", takes)
        check("a held button crosses", hand.push(20, driving, 5))
        hand.button(False)
        check("let go there: it is home", comes(lambda: not driving(), 5))
        # XWayland hears of it when the pointer comes in again, which KDE does not allow while it believes that a button is held.
        check("and KDE knows", comes(knows, 3))
    window.x.XCloseDisplay(window.display)


def lock(locked):
    """The lock is KDE's own. Only the program that asks for the password is another one, see kde-desktop-test.sh."""
    saver = ["org.freedesktop.ScreenSaver", "/org/freedesktop/ScreenSaver", "org.freedesktop.ScreenSaver."]
    ask = lambda what: subprocess.run(["dbus-send", "--session", "--print-reply", f"--dest={saver[0]}", saver[1], saver[2] + what],
                                      capture_output=True, text=True).stdout
    if locked:
        if os.path.exists("/tmp/unlock"):
            os.remove("/tmp/unlock")
        ask("Lock")
    else:
        open("/tmp/unlock", "w").close()
    wait("lock" if locked else "unlock", lambda: f"boolean {str(locked).lower()}" in ask("GetActive"))


def locked_screen(far):
    check("the pointer crosses", cross(far, 300) is not None)
    lock(True)
    check("KDE is locked: it is home", comes(lambda: not driving(), 5))
    check("and the pointer stays there", cross(far, 300) is None)
    enter(far)
    time.sleep(0.6)
    far.push(20, lambda: not driving("B"))
    check("who came from the other computer goes back", not driving())
    lock(False)
    check("it is unlocked: the pointer crosses", cross(far, 300) is not None)
    time.sleep(0.6)
    check("and comes home", hand.push(-4, lambda: not driving(), 5))


def start_kwin(outputs=1):
    """Gives the process."""
    global hand
    path = os.environ["XDG_RUNTIME_DIR"] + "/wayland-try"
    if os.path.exists(path):
        os.remove(path)
    env = dict(QT_QUICK_BACKEND="software", KWIN_WAYLAND_NO_PERMISSION_CHECKS="1")
    # For `Window`. With Plasma 5 it crashes without a screen, before Weave does anything, and KWin hangs then.
    xwayland = ["--xwayland"] if os.environ["KDE_SESSION_VERSION"] != "5" else []
    if not xwayland:
        # So that the program lies under the strips.
        os.makedirs(os.path.expanduser("~/.config"), exist_ok=True)
        with open(os.path.expanduser("~/.config/kwinrc"), "w") as config:
            config.write("[Windows]\nPlacement=Maximizing\n")
    kwin = start("kwin", ["kwin_wayland", "--virtual", "--width", "1280", "--height", str(HEIGHT), "--output-count", str(outputs),
                          "--socket", "wayland-try", *xwayland], **env)
    wait("KWin", lambda: os.path.exists(path), 60)
    hand = Hand(path)
    return kwin


def kwin_again(a, far, kwin, linked):
    """KWin starts anew, as after a crash, and KDE is locked after that."""
    kwin.kill()
    kwin.wait()
    kwin = start_kwin()
    check("KWin starts again: it captures", comes(lambda: capture(a).startswith("wayland") and cross(far, 300) is not None, 40), capture(a))
    lock(True)
    check("KDE is locked: it is home", comes(lambda: not driving(), 5))
    check("and the pointer stays there", cross(far, 300) is None)
    lock(False)
    check("it is unlocked: the pointer crosses", cross(far, 300) is not None)
    time.sleep(0.6)
    check("and comes home", hand.push(-4, lambda: not driving(), 5))
    before = saved(a)
    a.process.terminate()
    a.process.wait()
    kwin.kill()
    kwin.wait()
    a.start()
    wait("link after another start", linked)
    time.sleep(3)
    start_kwin()
    check("Weave starts before KWin: it captures", comes(lambda: capture(a).startswith("wayland"), 20), capture(a))
    check("with the same permission", before and saved(a) == before)


def not_saved(a, id_b, far, linked):
    """A yes that KDE does not keep is no no: after the end of the portal it asks again, and there is a way back."""
    a.cli("deny", id_b, "control")
    a.cli("allow", id_b, "control")
    wait("link: KDE asks only while somebody is there", linked)
    answers([ENTER], lambda: capture(a).startswith("wayland"))
    check("a yes without the tick is not saved", not saved(a))
    subprocess.run(["pkill", "-9", "-f", PORTAL], check=True)
    check("the portal ends: no capture", comes(lambda: not capture(a).startswith("wayland"), 5), capture(a))
    enter(far)
    answers([ENTER], lambda: capture(a).startswith("wayland"))
    check("the other computer gets back over the edge", far.push(20, lambda: not driving("B")) or not driving("B"))


def typed(far, away):
    """Whether a key goes to the other computer, or to the program here, and to nobody else."""
    here = lambda: lines("wev", f"key: {A + 8}; state: 1")
    before = here()
    hand.key(A, 1)
    came = comes(lambda: far.holds(A) if away else here() > before, 3)
    alone = here() == before if away else not far.holds(A)
    hand.key(A, 0)
    return came and alone and comes(lambda: not far.holds(A), 3)


def has_keyboard():
    """Whether the program here has it. KWin gives it back up to 1 ms after the pointer, and what is typed until then is lost."""
    return lines("wev", "wl_keyboard] enter") > lines("wev", "wl_keyboard] leave")


def clicked():
    before = lines("wev", "wl_pointer] button")
    hand.button(1)
    hand.button(0)
    time.sleep(0.1)
    return lines("wev", "wl_pointer] button") > before


def strips(a, id_b, linked, far):
    """KDE 5.27: strips along the edges, and nobody is asked."""
    start("wev", ["stdbuf", "-oL", "wev"], WAYLAND_DISPLAY="wayland-try")
    wait("program with the keyboard", lambda: lines("wev", "wl_keyboard] enter"))
    a.cli("allow", id_b, "control")
    # That ended the link.
    check("nobody is there: nothing is in use", comes(lambda: "it opens when a computer is here" in capture(a), 5), capture(a))
    wait("link after the rights", linked)
    check("nobody is asked: it captures", comes(lambda: capture(a).startswith("wayland"), 20), capture(a))
    for y in (90, 650) * int(sys.argv[2]):
        came = cross(far, y)
        check("it comes in where it left", came is not None and abs(came - y / (HEIGHT - 1)) < 0.01, f"{y} {came}")
        check("what is typed goes there", typed(far, True))
        time.sleep(0.6)
        check("it comes home", hand.push(-4, lambda: not driving(), 5))
        check("with the keyboard", comes(has_keyboard, 3))
        check("what is typed stays here", typed(far, False))
    # KDE has no protocol for a mouse of ours. So the first click only opens the strip, and the next one gets through.
    hand.to(1279, 300)
    hand.button(1)
    hand.button(0)
    # Also right after it came home, when the strip is new. A key within the same millisecond may be lost, so there is another.
    check("a click at the edge leaves the keyboard here", comes(lambda: typed(far, False), 8))
    time.sleep(1)
    check("the edge can be clicked", comes(clicked, 3))
    time.sleep(1)
    hand.button(1)
    check("with a button held since the edge it stays here", not hand.push(4, driving, 1))
    hand.button(0)
    hand.to(1200, 300)
    hand.button(1)
    check("with a held button it stays here", not hand.push(4, driving, 1))
    hand.button(0)
    check("without it, it crosses", hand.push(4, driving, 3))
    lock(True)
    check("KDE is locked: it is home", comes(lambda: not driving(), 5))
    check("and the pointer stays there", cross(far, 300) is None)
    lock(False)
    check("it is unlocked: what is typed stays here", comes(lambda: typed(far, False), 8))
    check("and the pointer crosses", cross(far, 300) is not None)
    a.process.kill()
    a.process.wait()
    check("Weave is killed: the keyboard is here", comes(has_keyboard, 3))
    check("and what is typed stays here", typed(far, False))


def desktop(outputs=1):
    """Starts KWin, and gives it, and what the programs in it need."""
    kwin = start_kwin(outputs)
    version = os.environ["KDE_SESSION_VERSION"]
    env = dict(WAYLAND_DISPLAY="wayland-try", QT_QUICK_BACKEND="software", KDE_FULL_SESSION="true", KDE_SESSION_VERSION=version)
    subprocess.run(["dbus-update-activation-environment", "XDG_CURRENT_DESKTOP=KDE", "XDG_SESSION_TYPE=wayland",
                    *(f"{k}={v}" for k, v in env.items())], check=True)
    return kwin, env


def main():
    start("pipewire", ["pipewire"])
    kwin, env = desktop()
    a, b = Daemon("A", 1826, **env), Daemon("B", 1827, **far_screen())
    id_a, id_b, linked = pair(a, b)
    b.cli("allow", id_a, "be-controlled")
    a.cli("kvm", "place", id_b, "right")
    far = FarMouse(":77")
    if os.environ["KDE_SESSION_VERSION"] == "5":
        return strips(a, id_b, linked, far)

    a.cli("allow", id_b, "control")
    wait("link after pairing", linked)
    answers([ESCAPE], lambda: "said no" in capture(a))
    check("a no is a no", "said no" in capture(a), capture(a))
    check("and nothing else is tried", cross(far, 300) is None)
    # The keys tick "without asking next time", if the question is there from the first one on.
    for _ in range(5):
        a.cli("deny", id_b, "control")
        a.cli("allow", id_b, "control")
        wait("link after the rights", linked)
        time.sleep(2)
        answers([TAB, SPACE, ENTER], lambda: capture(a).startswith("wayland"))
        if saved(a):
            break
    check("the permission is saved", saved(a))

    for _ in range(int(sys.argv[2])):
        for y, down in (90, 200), (650, -200):
            heights(far, y, down)
    used_at_the_edge(hand, 1280, 12, **env, GDK_BACKEND="wayland")

    a.cli("allow", id_b, "be-controlled")
    answers([ENTER], lambda: "backend libei" in a.cli("kvm"))
    b.cli("kvm", "place", id_a, "left")
    b.cli("allow", id_a, "control")
    wait("third link", linked)
    for _ in range(int(sys.argv[2])):
        visitor(far)
    enter(far)
    takes_back(far, hand.by)
    held_button()
    locked_screen(far)

    # Again without a question: from here on nobody presses Enter. KDE is locked when the other computer comes: it gets in.
    a.process.terminate()
    a.process.wait()
    lock(True)
    a.start()
    check("nobody is there: nothing is in use", "it opens when a computer is here" in a.cli("kvm"))
    wait("link after the start", linked)
    enter(far)
    far.push(20, lambda: not driving("B"))
    check("KDE is locked: who comes gets in", not driving("B"))
    lock(False)
    check("Weave starts again: it captures", comes(lambda: capture(a).startswith("wayland"), 20), capture(a))
    for what, end in (
        ("KDE's part of the portal ends", lambda: subprocess.run(["pkill", "-9", "-f", BACKEND], check=True)),
        ("Meta+Shift+Escape", lambda: hand.keys(META, SHIFT, ESCAPE)),
    ):
        check("the pointer crosses", cross(far, 300) is not None)
        end()
        check(f"{what}: it is home", comes(lambda: not driving(), 5))
        check("and crosses again", comes(lambda: cross(far, 300) is not None, 40))
        check("and comes home", hand.push(-4, lambda: not driving(), 5) or not driving())
    enter(far)
    far.push(20, lambda: not driving("B"))
    check("the other computer controls this one again, too", not driving("B"))
    kwin_again(a, far, kwin, linked)
    wait("link after another start", linked)
    check("the pointer crosses", cross(far, 300) is not None)
    subprocess.run(["pkill", "-9", "-f", PORTAL], check=True)
    check("the portal ends: it is home", comes(lambda: not driving(), 5))
    # If KWin ends the capture before the bus says that the portal is gone, Weave begins another one at once.
    check("and Weave says why, or goes on", comes(lambda: "portal of the desktop ended" in capture(a) or cross(far, 300) is not None, 5), capture(a))
    a.cli("deny", id_b, "control")
    a.cli("deny", id_b, "be-controlled")
    check("nobody controls anybody: the permission is gone", comes(lambda: not saved(a), 5))
    a.cli("allow", id_b, "be-controlled")
    answers([ENTER], lambda: "backend libei" in a.cli("kvm"))
    not_saved(a, id_b, far, linked)


if __name__ == "__main__":
    run(main)
