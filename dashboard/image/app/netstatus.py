#!/usr/bin/env python3
"""The bar's network indicator, for a waybar custom module (return-type json): how this node is connected.

ETH: a link on a USB Ethernet adapter (the port in host mode); USB: USB networking (usb0, the port in device
mode); amber NO API when the link is up but the cluster's API server doesn't answer; red NO LINK without one.
The glyph above the caption, as the battery's.
"""
import json
import os
import socket


def up(iface):
    try:
        with open(f"/sys/class/net/{iface}/carrier") as f:
            return f.read().strip() == "1"
    except OSError:
        return False


def api():
    try:
        socket.create_connection((os.environ["KUBERNETES_SERVICE_HOST"], int(os.environ["KUBERNETES_SERVICE_PORT"])),
                                 timeout=2).close()
        return True
    except (KeyError, OSError):
        return False


links = sorted(os.listdir("/sys/class/net"))
if any(i.startswith(("eth", "en")) and up(i) for i in links):
    glyph, caption = "<span font_family='Font Awesome 7 Free'>\uf796</span>", "ETH"
elif up("usb0"):
    glyph, caption = "<span font_family='Font Awesome 7 Brands'>\uf287</span>", "USB"
else:
    glyph, caption = "<span font_family='Font Awesome 7 Free'>\ue560</span>", "NO LINK"
cls = "nolink" if caption == "NO LINK" else "link" if api() else "noapi"
if cls == "noapi":
    caption = "NO API"
print(json.dumps({"text": f"<span size='16pt'>{glyph}</span>\n{caption}", "class": cls}))
