# SPDX-License-Identifier: GPL-3.0-only
"""What the tests of the picture on a real GNOME and a real KDE share. `capture`, an example of deskweave-media, is the one who
looks. It prints what comes, and with each picture how many pixels have a colour that only the rectangle of this test has. That
is the area of the rectangle, unless a piece of it is old."""
import json
import subprocess
import threading
import time

from desktop_test import BIN, check, comes, log


class Look:
    def __init__(self, *args):
        self.process = subprocess.Popen([f"{BIN}/capture", *args], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        self.lines, self.since = [], time.monotonic()
        threading.Thread(target=self.read, daemon=True).start()

    def read(self):
        for line in self.process.stdout:
            self.lines.append(line.strip().split(" ", 1)[1])

    def has(self, start):
        return next((line for line in self.lines if line.startswith(start)), None)

    def says(self, start, limit=5.0):
        return comes(lambda: self.has(start), limit)

    def pictures(self):
        return sum(line.startswith("picture") for line in self.lines)

    def last(self, start):
        return next((line for line in reversed(self.lines) if line.startswith(start)), None)

    def shows(self, area):
        return comes(lambda: self.last("secret") == f"secret {area}", 3)

    def order(self, what="end"):
        self.process.stdin.write(what + "\n")
        self.process.stdin.flush()

    def gone(self):
        self.process.kill()
        self.process.wait()


def draws(program="capture"):
    """The desktop draws for the program now."""
    things = json.loads(subprocess.run(["pw-dump"], capture_output=True, text=True, check=True).stdout)
    nodes = [thing["info"] for thing in things if thing["type"].endswith(":Node")]
    return any(node["state"] == "running" and node["props"].get("node.name") == program for node in nodes)


def begins(token):
    """One that asks nobody."""
    look = Look("always", token)
    check("with the token it begins without a question", look.says("picture"), look.lines)
    return look


def pointer_before_a_pause(look, move):
    """It moves, and after that nobody looks for longer than a second."""
    for place in (700, 400), (760, 440):
        look.order("wait 1500")
        time.sleep(0.3)
        move(*place)
        check("where the pointer went before a pause is told after it",
              comes(lambda: look.last("pointer") == f"pointer Some({place})", 4), look.lines[-3:])


def screen(answer, rectangle, sign, lock, rounds, beside=True):
    """`answer` waits for the question of the desktop and says yes or no to it. Without `beside` the desktop draws the pointer into the
    picture. Gives the token."""
    look = Look("once")
    answer(look, True)
    check("a yes gives the picture", look.says("picture"), look.lines)
    check("the question is told, and there is no token for once", look.lines[:3] == ["asks true", "asks false", "open"], look.lines[:3])
    check("the pointer comes beside it" if beside else "the pointer does not come beside it", look.says("shape", 5 if beside else 1) == beside)
    for i in range(20 * rounds):
        width, height = 40 + i % 7, 60 + i % 3
        rectangle(20 + i * 37 % 400, 20 + i * 11 % 200, width, height)
        if not look.shows(width * height):
            check("each change arrives", False, look.lines[-3:])
    for i in range(12):
        look.order("wait 300")
        for k in range(5):
            time.sleep(0.03)
            rectangle(30, 30, 40 + i * 5 + k, 50)
        check("who looks slowly sees the last change, too", look.shows((44 + i * 5) * 50), look.lines[-3:])
    time.sleep(1)
    before = look.pictures()
    time.sleep(3)
    # One is the clock of the desktop.
    check("the desktop draws for it", draws())
    check("no picture while nothing changes", look.pictures() <= before + 1, look.lines[-3:])
    # `capture` sleeps until something comes. The first picture has all of the screen, and so has one after a pause.
    for i in range(4):
        # Twice, as it may be switched off and on when a picture is missing.
        check("a rest is no pause", not comes(lambda: not (draws() or draws()), 1.5))
        rectangle(100, 100, 130 + i, 50)
        check("a change after a rest arrives", look.shows((130 + i) * 50), look.lines[-3:])
    for i in range(rounds):
        look.order("wait 3500")
        time.sleep(0.3)
        rectangle(300, 200, 90 + i, 50)
        check("nobody fetches the picture: the desktop draws no more", comes(lambda: not draws(), 2.5))
        rectangle(30, 30, 90 + i, 50)  # both changes are in the next picture
        check("a change during a pause arrives after it", look.says(f"secret {(90 + i) * 50}", 6), look.lines[-3:])
    # Here GNOME names all of the screen as changed, and KDE all of the window. That the places of both changes count shows only the unit
    # test `all_that_changed_since_the_last_fetch_counts`.
    for i in range(rounds):
        for late, what in (400, "of two changes before a fetch the last one is seen"), (1500, "a picture that is fetched too late comes again"):
            rectangle(30, 30, 100 + i, 50)
            look.shows((100 + i) * 50)
            look.order(f"late {late}")
            rectangle(200, 30, 110 + i, 50)
            time.sleep(0.15)
            rectangle(200, 200, 120 + i, 50)
            check(what, look.shows((120 + i) * 50), look.lines[-3:])
    # GNOME shows its sign for five seconds at least.
    time.sleep(max(0, look.since + 8 - time.monotonic()))
    check("the desktop shows its sign", sign())
    look.gone()
    check("the sign goes within a second, also when the program was killed", comes(lambda: not sign(), 1))

    look = Look("once")
    answer(look, False)
    check("a no is a no", look.says("none SaidNo"), look.lines)
    look = Look("always", "nonsense")
    answer(look, True)
    check("a token that is none asks again", look.says("picture"), look.lines)
    token = (look.has("token ") or "token ").split(" ")[1]
    check("and there is a new one", token not in ("", "nonsense"))
    look.gone()
    for _ in range(rounds):
        look = begins(token)
        look.order()
        check("it ends", look.says("closed"), look.lines[-3:])
    if not lock:
        log("left out: the lock")
        return token
    for _ in range(rounds):
        look = begins(token)
        rectangle(30, 30, 80, 50)
        look.shows(80 * 50)
        lock(True)
        seen = look.pictures()
        check("the lock ends it", look.says("end Locked", 2), look.lines[-3:])
        check("nothing of the desktop comes after the lock", look.pictures() == seen or look.shows(0), look.lines[-5:])
        for args in ("always", token), ("once",):
            look = Look(*args)
            check("nobody begins while it is locked", look.says("none Locked") and look.lines == ["none Locked"], look.lines)
        lock(False)
        time.sleep(1)
    return token


def without_pipewire(token, sign):
    look = begins(token)
    subprocess.run(["pkill", "-9", "-x", "pipewire"], check=True)
    check("it ends with PipeWire", look.says("end Broken"), look.lines[-3:])
    check("and the sign goes", comes(lambda: not sign(), 6))
