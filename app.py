# SPDX-License-Identifier: GPL-3.0-only
"""A Wayland window that a file can be dragged out of, or one that takes it. Prints what happens."""
import sys

import gi
gi.require_version("Gtk", "4.0")
gi.require_version("Gdk", "4.0")
from gi.repository import Gdk, Gio, GLib, GObject, Gtk

role, path = sys.argv[1], sys.argv[2]
loop = GLib.MainLoop()


def say(*words):
    print(*words, flush=True)


win = Gtk.Window(title=role, default_width=360, default_height=260)
win.set_titlebar(Gtk.HeaderBar())
label = Gtk.Label(label=role, hexpand=True, vexpand=True)
win.set_child(label)

if role in ("source", "text", "x11"):
    if role == "text":
        content = GObject.Value(str, "only words")
    else:
        content = GObject.Value(Gdk.FileList, Gdk.FileList.new_from_list([Gio.File.new_for_path(path)]))
    drag = Gtk.DragSource(actions=Gdk.DragAction.COPY | Gdk.DragAction.MOVE)
    drag.connect("prepare", lambda *_: Gdk.ContentProvider.new_for_value(content))
    drag.connect("drag-begin", lambda *_: say("drag-begin"))

    def cancelled(_source, _drag, reason):
        say("drag-cancel", reason.value_nick)
        return False

    drag.connect("drag-cancel", cancelled)
    drag.connect("drag-end", lambda _s, _d, delete: say("drag-end delete=%s" % delete))
    label.add_controller(drag)
elif role in ("marks", "x11marks"):
    label = Gtk.TextView(hexpand=True, vexpand=True)
    label.get_buffer().set_text("\n".join("line %d of words" % i for i in range(200)))
    scrolled = Gtk.ScrolledWindow(child=label, overlay_scrolling=False)
    win.set_child(scrolled)
    label.get_buffer().connect("mark-set", lambda b, _i, m: m.get_name() == "insert" and say(
        "marked %d" % (lambda s: s[1].get_offset() - s[0].get_offset() if s else 0)(b.get_selection_bounds())))
    scrolled.get_vadjustment().connect("value-changed", lambda v: say("scrolled %d" % v.get_value()))
    raw = Gtk.EventControllerLegacy(propagation_phase=Gtk.PropagationPhase.CAPTURE)
    names = {Gdk.EventType.BUTTON_PRESS: "raw-press", Gdk.EventType.BUTTON_RELEASE: "raw-release",
             Gdk.EventType.KEY_PRESS: "raw-key"}
    raw.connect("event", lambda _c, e: say(names[e.get_event_type()]) if e.get_event_type() in names else False)
    win.add_controller(raw)
else:
    def dropped(_target, value, _x, _y):
        say("DROP", value if isinstance(value, str) else ",".join(f.get_basename() for f in value.get_files()))
        return True

    for kind in (Gdk.FileList, str):
        drop = Gtk.DropTarget.new(kind, Gdk.DragAction.COPY)
        drop.connect("enter", lambda *_: (say("enter"), Gdk.DragAction.COPY)[1])
        drop.connect("leave", lambda *_: say("leave"))
        drop.connect("drop", dropped)
        label.add_controller(drop)
    click = Gtk.GestureClick()
    click.connect("pressed", lambda *_: say("click-pressed"))
    click.connect("released", lambda *_: say("click-released"))
    label.add_controller(click)

win.connect("close-request", lambda *_: loop.quit())
win.present()
if role.startswith("x11"):
    gi.require_version("GdkX11", "4.0")
    from gi.repository import GdkX11  # noqa: F401
    say("xid %#x" % win.get_surface().get_xid())
say("shown")
loop.run()
