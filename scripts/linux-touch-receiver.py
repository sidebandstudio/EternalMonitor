#!/usr/bin/env python3
"""Test receiver for scripts/test-linux-wayland.sh --touch only.

A native GTK3 window fills the monitor at LEFT TOP WIDTH HEIGHT and prints
one JSON object per line for every touch, click, key and focus change GNOME
delivers to it. It never sends input. It exits on "quit" or a closed stdin,
and by itself after LIMIT seconds, so a lost test cannot leave it behind.
"""
import json
import sys

import gi

gi.require_version("Gdk", "3.0")
gi.require_version("Gtk", "3.0")
from gi.repository import Gdk, GLib, Gtk  # noqa: E402

LEFT, TOP, WIDTH, HEIGHT = (int(value) for value in sys.argv[1:5])
LIMIT = int(sys.argv[5])
PHASES = {
    Gdk.EventType.TOUCH_BEGIN: "begin",
    Gdk.EventType.TOUCH_UPDATE: "update",
    Gdk.EventType.TOUCH_END: "end",
    Gdk.EventType.TOUCH_CANCEL: "cancel",
}
MODIFIERS = {
    "control": Gdk.ModifierType.CONTROL_MASK,
    "shift": Gdk.ModifierType.SHIFT_MASK,
    "alt": Gdk.ModifierType.MOD1_MASK,
    "super": Gdk.ModifierType.SUPER_MASK,
}

active = {}  # GDK sequence -> label, while the touch is down
labels = 0
status = 0
announced = False


def say(event, **fields):
    print(json.dumps({"event": event, **fields}), flush=True)


def geometry(monitor):
    area = monitor.get_geometry()
    return [area.x, area.y, area.width, area.height]


def stop(code):
    global status
    status = code
    Gtk.main_quit()
    return False


window = Gtk.Window(title="Eternal Monitor touch receiver")
window.set_decorated(False)
area = Gtk.DrawingArea()
area.set_can_focus(True)
area.add_events(
    Gdk.EventMask.TOUCH_MASK
    | Gdk.EventMask.BUTTON_PRESS_MASK
    | Gdk.EventMask.BUTTON_RELEASE_MASK
)
window.add(area)
window.add_events(
    Gdk.EventMask.KEY_PRESS_MASK
    | Gdk.EventMask.KEY_RELEASE_MASK
    | Gdk.EventMask.FOCUS_CHANGE_MASK
)


def on_draw(_widget, cairo):
    cairo.set_source_rgb(0.1, 0.35, 0.6)
    cairo.paint()
    return False


def on_touch(_widget, event):
    global labels
    phase = PHASES.get(event.type)
    if phase is None:
        return False
    sequence = hash(event.sequence)
    if phase == "begin":
        if sequence in active:
            say("error", reason="a second begin for a held sequence")
        labels += 1
        active[sequence] = labels
        label = labels
    elif sequence in active:
        label = active[sequence]
        if phase in ("end", "cancel"):
            del active[sequence]
    else:
        say("error", reason=f"{phase} for a sequence that never began")
        return True
    say("touch", phase=phase, id=label, x=round(event.x, 2), y=round(event.y, 2),
        held=len(active))
    return True


def on_key(_widget, event):
    state = [name for name, mask in MODIFIERS.items() if event.state & mask]
    say("key", down=event.type == Gdk.EventType.KEY_PRESS, code=event.hardware_keycode,
        keyval=Gdk.keyval_name(event.keyval), state=state)
    return True


def on_click(_widget, event):
    say("click", down=event.type == Gdk.EventType.BUTTON_PRESS,
        button=event.button, x=event.x, y=event.y)
    return True


def on_focus(_widget, event):
    say("focus", focused=bool(event.in_))
    return False


area.connect("draw", on_draw)
area.connect("touch-event", on_touch)
area.connect("button-press-event", on_click)
area.connect("button-release-event", on_click)
window.connect("key-press-event", on_key)
window.connect("key-release-event", on_key)
window.connect("focus-in-event", on_focus)
window.connect("focus-out-event", on_focus)
window.connect("delete-event", lambda *_: stop(4))


def wanted():
    display = Gdk.Display.get_default()
    for index in range(display.get_n_monitors()):
        if geometry(display.get_monitor(index)) == [LEFT, TOP, WIDTH, HEIGHT]:
            return index
    return None


def place():
    index = wanted()
    if index is None:
        return True
    window.fullscreen_on_monitor(window.get_screen(), index)
    window.show_all()
    area.grab_focus()
    GLib.timeout_add(50, announce)
    return False


def announce():
    """Ready only once the window covers exactly the granted monitor."""
    global announced
    surface = window.get_window()
    if surface is None or not window.get_mapped() or not window.is_active():
        return True
    monitor = Gdk.Display.get_default().get_monitor_at_window(surface)
    size = [area.get_allocated_width(), area.get_allocated_height()]
    if monitor is None or geometry(monitor) != [LEFT, TOP, WIDTH, HEIGHT]:
        return True
    if size != [WIDTH, HEIGHT]:
        return True
    # Wait for Mutter to finish mapping the surface. The GTK size often
    # arrives before the compositor applies its first input region.
    display = Gdk.Display.get_default()
    display.sync()
    announced = True
    say("ready", monitor=geometry(monitor), size=size, connector=monitor.get_model())
    return False


def on_input(source, condition):
    line = source.readline() if condition & GLib.IO_IN else ""
    if line.strip() == "quit" or not line:
        say("bye", held=sorted(active.values()), announced=announced)
        return stop(0)
    return True


def expired():
    display = Gdk.Display.get_default()
    monitors = [geometry(display.get_monitor(i)) for i in range(display.get_n_monitors())]
    say("expired", monitors=monitors, announced=announced)
    return stop(3)


if getattr(Gdk.Display.get_default(), "__gtype__", None) is None or \
        Gdk.Display.get_default().__gtype__.name != "GdkWaylandDisplay":
    say("error", reason="not a Wayland display")
    sys.exit(2)
GLib.io_add_watch(sys.stdin, GLib.PRIORITY_DEFAULT, GLib.IO_IN | GLib.IO_HUP, on_input)
GLib.timeout_add_seconds(LIMIT, expired)
GLib.timeout_add(50, place)
Gtk.main()
sys.exit(status)
