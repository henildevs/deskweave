# SPDX-License-Identifier: GPL-3.0-only
"""Run by kde-desktop-test.sh: the picture of a real KDE Plasma 6 without a screen. With `window` it is the one with the
rectangle, which reads x, y, width and height."""
import importlib
import os
import subprocess
import sys
import threading
import time

import gi
from gi.repository import Gio, GLib


def window():
    gi.require_version("Gtk", "4.0")
    from gi.repository import Gtk
    at = [0, 0, 0, 0]

    def draw(_area, cairo, *_):
        cairo.set_source_rgb(0.9, 0.9, 0.8)
        cairo.paint()
        cairo.set_source_rgb(1, 0, 128 / 255)
        cairo.rectangle(*at)
        cairo.fill()

    def read(area):
        for line in sys.stdin:
            at[:] = map(int, line.split())
            GLib.idle_add(area.queue_draw)

    def begin(app):
        area = Gtk.DrawingArea()
        area.set_draw_func(draw)
        Gtk.ApplicationWindow(application=app, default_width=700, default_height=450, child=area).present()
        threading.Thread(target=read, args=(area,), daemon=True).start()

    app = Gtk.Application(application_id="org.example.rectangle")
    app.connect("activate", begin)
    app.run([])


if sys.argv[1] == "window":
    window()
    sys.exit()

from desktop_test import DIR, check, run, start, wait
from look_test import look as two_computers
from screen_test import begins, screen, without_pipewire

kde = importlib.import_module("kde-desktop-test")
bus = Gio.bus_get_sync(Gio.BusType.SESSION)
signs = set()  # the names of those that have one in the panel, which is not there: `panel` plays its part


def panel():
    here = """<node><interface name="org.kde.StatusNotifierWatcher">
        <method name="RegisterStatusNotifierItem"><arg type="s" direction="in"/></method>
        <method name="RegisterStatusNotifierHost"><arg type="s" direction="in"/></method>
        <property name="RegisteredStatusNotifierItems" type="as" access="read"/>
        <property name="IsStatusNotifierHostRegistered" type="b" access="read"/>
        <property name="ProtocolVersion" type="i" access="read"/></interface></node>"""
    has = dict(RegisteredStatusNotifierItems=("as", []), IsStatusNotifierHostRegistered=("b", True), ProtocolVersion=("i", 0))

    def called(_bus, _sender, _path, _interface, _method, args, answer):
        name, = args.unpack()
        signs.add(name)
        Gio.bus_watch_name_on_connection(bus, name, Gio.BusNameWatcherFlags.NONE, None, lambda *_: signs.discard(name))
        answer.return_value(None)
    bus.register_object("/StatusNotifierWatcher", Gio.DBusNodeInfo.new_for_xml(here).interfaces[0], called,
                        lambda *args: GLib.Variant(*has[args[4]]), None)
    Gio.bus_own_name_on_connection(bus, "org.kde.StatusNotifierWatcher", Gio.BusNameOwnerFlags.NONE, None, None)
    threading.Thread(target=GLib.MainLoop().run, daemon=True).start()


def call(name, path, interface, method, *args):
    return bus.call_sync(name, path, interface, method, GLib.Variant(*args), None, 0, 5000, None).unpack()


def stop_at_the_sign():
    name, = signs
    menu, = call(name, "/StatusNotifierItem", "org.freedesktop.DBus.Properties", "Get", "(ss)", ("org.kde.StatusNotifierItem", "Menu"))
    _, layout = call(name, menu, "com.canonical.dbusmenu", "GetLayout", "(iias)", (0, -1, []))
    items = {item[1].get("label", ""): item[0] for item in layout[2]}
    check("the sign has one thing to choose", any(items), items)
    item = next(item for label, item in items.items() if label)
    call(name, menu, "com.canonical.dbusmenu", "Event", "(isvu)", (item, "clicked", GLib.Variant("i", 0), 0))


def display(what):
    subprocess.run(["kscreen-doctor", f"output.{what}"], check=True, stdout=subprocess.DEVNULL)


def main():
    panel()
    start("pipewire", ["pipewire"])
    start("wireplumber", ["wireplumber"])
    env = kde.desktop(outputs=2)[1]
    os.environ.update(env)
    display("Virtual-1.disable")
    with open(f"{DIR}/window.log", "ab") as log:
        shown = subprocess.Popen([sys.executable, __file__, "window"], stdin=subprocess.PIPE, stderr=log, text=True,
                                 env={**os.environ, "GDK_BACKEND": "wayland", "GSK_RENDERER": "cairo"})

    def rectangle(*at):
        print(*at, file=shown.stdin, flush=True)

    def answer(look, yes):
        for _ in range(12):  # a key before the question is there does nothing
            time.sleep(1.5)
            if look.has("picture") or look.has("none"):
                return
            kde.hand.keys(kde.ENTER if yes else kde.ESCAPE)

    sign = lambda: bool(signs)
    token = screen(answer, rectangle, sign, kde.lock, int(sys.argv[2]))
    look = begins(token)
    wait("sign", sign)
    stop_at_the_sign()
    check("who stops it at the sign stops it", look.says("end Stopped"), look.lines[-3:])
    display("Virtual-1.enable")
    time.sleep(1)
    look = begins(token)
    display("Virtual-1.disable")  # the other one
    wait("sign", sign)
    stop_at_the_sign()
    check("a stop is a stop, also when another display has just gone", look.says("end Stopped"), look.lines[-3:])
    display("Virtual-1.enable")
    time.sleep(1)
    look = begins(token)
    display("Virtual-0.disable")
    check("a display that goes is not a stop", look.says("end Gone"), look.lines[-3:])
    display("Virtual-0.enable")
    time.sleep(1)
    rectangle(30, 30, 80, 50)
    two_computers(answer, sign, stop_at_the_sign, kde.lock, 80 * 50)
    without_pipewire(token, sign)
    shown.kill()


run(main)
