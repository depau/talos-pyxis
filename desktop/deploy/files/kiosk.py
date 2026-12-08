#!/usr/bin/env python3
"""A web page as a desktop app: one WebKit view, no browser chrome.

    kiosk.py <app_id> <url>

The Wayland app_id picks the workspace (sway `assign` rules). Failed loads and crashed web processes reload.
"""
import sys

import gi

gi.require_version("Gtk", "3.0")
gi.require_version("WebKit2", "4.1")
from gi.repository import GLib, Gtk, WebKit2  # noqa: E402

app_id, url = sys.argv[1:3]
GLib.set_prgname(app_id)  # GTK uses it as the Wayland app_id


def reload_later(*_):
    GLib.timeout_add_seconds(5, lambda: view.load_uri(url) and False)
    return True


view = WebKit2.WebView()
view.get_settings().set_enable_smooth_scrolling(True)
view.connect("load-failed", reload_later)
view.connect("web-process-terminated", reload_later)
view.load_uri(url)

win = Gtk.Window(title=app_id)
win.add(view)
win.connect("destroy", Gtk.main_quit)
win.show_all()
Gtk.main()
