#!/usr/bin/env python3
"""Web pages as windows: one WebKit view each, no browser chrome, all in one process.

    kiosk.py <app_id> <title>=<url>...

Windows share the Wayland app_id and differ by title, which sway `assign` rules match to put each on its
workspace. Failed loads (showing the error meanwhile) and crashed web processes reload.
"""
import html
import sys

import gi

gi.require_version("Gtk", "3.0")
gi.require_version("WebKit2", "4.1")
from gi.repository import Gdk, GLib, Gtk, WebKit2  # noqa: E402

app_id, pages = sys.argv[1], [arg.split("=", 1) for arg in sys.argv[2:]]
GLib.set_prgname(app_id)  # GTK uses it as the Wayland app_id

# black until a page has drawn (WebKit and GTK paint white): no white flash on the OLED
BLACK = Gdk.RGBA(0, 0, 0, 1)
css = Gtk.CssProvider()
css.load_from_data(b"window { background: #000; }")
Gtk.StyleContext.add_provider_for_screen(Gdk.Screen.get_default(), css, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION)

# a failed load's page: the error centred, clear of the screen's rounded corners
ERROR = ('<html><body style="margin:0;height:100vh;display:grid;place-items:center;background:#000">'
         '<p style="max-width:80%;text-align:center;font:14px \'DejaVu Sans Mono\',monospace;color:#ff3b30">{}</p>'
         '</body></html>')


def window(title, url):
    view = WebKit2.WebView()
    view.set_background_color(BLACK)
    view.get_settings().set_enable_smooth_scrolling(True)

    def reload_later(*_):
        GLib.timeout_add_seconds(5, lambda: view.load_uri(url))  # returns None: runs once
        return True

    def failed(_view, _event, uri, error):
        if error.matches(WebKit2.NetworkError.quark(), WebKit2.NetworkError.CANCELLED):
            return False  # a newer load replaced it
        # say so rather than stay black: the slideshow closes windows that stay black, the kiosk with them
        view.load_alternate_html(ERROR.format(html.escape(f"{title}: {error.message} · retrying")), uri, None)
        return reload_later()

    view.connect("load-failed", failed)
    view.connect("web-process-terminated", reload_later)
    view.load_uri(url)
    win = Gtk.Window(title=title)
    win.add(view)
    win.connect("destroy", Gtk.main_quit)
    win.show_all()


for title, url in pages:
    window(title, url)
Gtk.main()
