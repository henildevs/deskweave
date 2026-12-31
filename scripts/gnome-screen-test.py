# SPDX-License-Identifier: GPL-3.0-only
"""Run by gnome-desktop-test.sh with TEST=gnome-screen-test.py: the picture of a real GNOME without a screen."""
import importlib
import os
import subprocess
import sys
import time

from desktop_test import check, comes, run, start, wait
from look_test import look as two_computers
from screen_test import begins, pointer_before_a_pause, screen, without_pipewire

gnome = importlib.import_module("gnome-desktop-test")
js, windows = gnome.js, gnome.windows
DISPLAYS = "org.gnome.Mutter.DisplayConfig", "/org/gnome/Mutter/DisplayConfig", "org.gnome.Mutter.DisplayConfig"


COVER = """import gi
gi.require_version("Gtk", "4.0")
from gi.repository import GLib, Gtk
window = Gtk.Window(title="cover")
window.fullscreen()
window.present()
GLib.MainLoop().run()"""


def rectangle(x, y, width, height):
    js(f"""(() => {{
        globalThis.box ??= (() => {{ const b = new imports.gi.St.Widget(); Main.uiGroup.add_child(b); return b; }})();
        box.set_position({x}, {y + 60}); box.set_size({width}, {height}); box.style = 'background-color: #ff0080'; return 1; }})()""")


def sign():
    return js("Main.panel.statusArea.screenSharing.visible")


def move(x, y):
    """With one mouse of the shell itself for the whole test. Those of the other tests have the same sign as the picture."""
    js(f"""(() => {{
        const {{ Clutter, GLib }} = imports.gi;
        globalThis.hand ??= (global.stage.context?.get_backend() ?? Clutter.get_default_backend()).get_default_seat()
            .create_virtual_device(Clutter.InputDeviceType.POINTER_DEVICE);
        globalThis.press ??= down => hand.notify_button(GLib.get_monotonic_time(), Clutter.BUTTON_PRIMARY, Clutter.ButtonState[down]);
        hand.notify_absolute_motion(GLib.get_monotonic_time(), {x}, {y}); return 1; }})()""")


def click(x, y):
    move(x, y)
    for down in "PRESSED", "RELEASED":
        time.sleep(0.1)
        js(f"press('{down}'); 1")


def scaled(scale):
    serial, monitors, *_ = gnome.call(*DISPLAYS, "GetCurrentState")
    name, modes, _ = min(monitors)
    used = [(0, 0, scale, 0, True, [(name[0], modes[0][0], {})])]
    gnome.call(*DISPLAYS, "ApplyMonitorsConfig", "(uua(iiduba(ssa{sv}))a{sv})", serial, 1, used, {})


def main():
    start("pipewire", ["pipewire"])
    wait("PipeWire", lambda: os.path.exists(os.environ["XDG_RUNTIME_DIR"] + "/pipewire-0"))
    start("wireplumber", ["wireplumber"])
    # For 125 %. GNOME 51 has it without, and does not know the word any more.
    subprocess.run(["gsettings", "set", "org.gnome.mutter", "experimental-features", "['scale-monitor-framebuffer']"], check=False)
    os.environ.update(gnome.desktop())
    click(640, 400)  # the first one of a new mouse is lost
    known = {w[0] for w in windows()}

    def answer(_look, yes):
        asks = lambda: next((w for w in windows() if w[0] not in known and w[3] > 100), None)
        wait("question", asks)
        time.sleep(1.2)  # it grows, and only then takes a click
        title, x, y, width, _ = asks()
        click(x + (width - 40 if yes else 50), y + 24)
        check("the question goes", comes(lambda: not asks(), 5), title)

    # Ubuntu's container has no login manager, without which GNOME does not lock.
    beside = gnome.VERSION >= 51
    token = screen(answer, rectangle, sign, gnome.lock if gnome.VERSION >= 51 else None, gnome.ROUNDS, beside)

    look = begins(token)
    rectangle(30, 30, 80, 50)
    check("the rectangle is there", look.shows(80 * 50))
    for _ in range(gnome.ROUNDS):
        for x, y, is_over in (60, 100, True), (900, 500, False):
            move(x, y)
            if beside:
                check("a pointer that moves is news", comes(lambda: look.last("pointer") == f"pointer Some(({x}, {y}))", 3), look.lines[-3:])
                time.sleep(0.3)
                check("and it is not in the picture", look.shows(80 * 50), look.lines[-3:])
            else:
                covers = lambda: look.last("secret") != f"secret {80 * 50}"
                check("the pointer moves in the picture", comes(lambda: covers() == is_over, 3), look.lines[-3:])
                check("and does not come beside it", not look.has("pointer Some"))
    if beside:
        pointer_before_a_pause(look, move)
    look.gone()

    def stop():
        x, y, width, height = js("""(() => { const s = Main.panel.statusArea.screenSharing;
            return [...s.get_transformed_position(), s.width, s.height]; })()""")
        click(x + width / 2, y + height / 2)

    look = begins(token)
    stop()
    check("who stops it at the sign stops it", look.says("end Stopped"), look.lines[-3:])
    for scale, wanted in (1.25, 150), (1.0, 120):
        look = begins(token)
        scaled(scale)
        check("another scale ends it", look.says("end Gone"), look.lines[-3:])
        time.sleep(1)
        look = begins(token)
        check(f"the next one has the scale {scale}", look.says(f"size Some((1280, 720, {wanted}))"), look.lines)
        look.gone()

    def hide(how):
        if how == "covered":
            start("cover", [sys.executable, "-c", COVER], GDK_BACKEND="wayland")
            wait("the cover", lambda: any(w[0] == "cover" and w[3] >= gnome.WIDTH for w in windows()))
        title, does = {"workspace": ("Shown - Weave", "w.change_workspace_by_index(1, true)"), "minimised": ("Shown - Weave", "w.minimize()"),
                       "covered": ("cover", "w.make_above()"), None: ("Shown - Weave", "w.unminimize(); w.change_workspace_by_index(0, true)")}[how]
        js(f"(() => {{ const w = global.get_window_actors().map(a => a.meta_window).find(w => w.title === '{title}'); {does}; return 1; }})()")

    two_computers(answer, rectangle, sign, stop, gnome.lock if gnome.VERSION >= 51 else None, hide)
    without_pipewire(token, sign)


run(main)
