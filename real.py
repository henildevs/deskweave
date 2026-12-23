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
    # "Allow" and "Share" are at the right end of the title bar.
    mouse.to(x + w - 40, y + 24)
    mouse.button(True)
    mouse.button(False)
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


a, b = pair("after", True)
pump(0.5)
mouse.to(600, 650)
mouse.keep_pushing()
ok = wait("driving", lambda: a.count("kvm: driving") > 0, 3, must=False)
mouse.stop()
answer("e0", "the real program crosses with a bare push", ok)
for line in [l for l in a.lines() if "kvm" in l][-30:]:
    log("  A:", line[:200])
