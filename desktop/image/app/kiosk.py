#!/usr/bin/env python3
"""Web pages as desktop windows: one WebKit view each, no browser chrome, all in one process.

    kiosk.py <app_id> <title>=<url>...

Windows share the Wayland app_id and differ by title, which sway `assign` rules match to put each on its
workspace. Failed loads and crashed web processes reload.
"""
import sys

import gi

gi.require_version("Gtk", "3.0")
gi.require_version("WebKit2", "4.1")
from gi.repository import GLib, Gtk, WebKit2  # noqa: E402

app_id, pages = sys.argv[1], [arg.split("=", 1) for arg in sys.argv[2:]]
GLib.set_prgname(app_id)  # GTK uses it as the Wayland app_id


def window(title, url):
    view = WebKit2.WebView()
    view.get_settings().set_enable_smooth_scrolling(True)

    def reload_later(*_):
        GLib.timeout_add_seconds(5, lambda: view.load_uri(url))  # returns None: runs once
        return True

    view.connect("load-failed", reload_later)
    view.connect("web-process-terminated", reload_later)
    view.load_uri(url)
    win = Gtk.Window(title=title)
    win.add(view)
    win.connect("destroy", Gtk.main_quit)
    win.show_all()


for title, url in pages:
    window(title, url)
Gtk.main()
