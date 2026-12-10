#!/usr/bin/env python3
"""Workspace slideshow: when no workspace switch happened for a while, show the next workspace.

    slideshow.py [seconds per workspace, default 60]

Any switch (a tap on the bar, or the slideshow's own) restarts the countdown. Run it from sway (`exec`):
swaymsg finds sway through SWAYSOCK; when sway goes away, so does this.

A workspace whose windows showed nothing (all black) for its whole turn has them closed: a web view can wedge
and stop drawing with its page still running, and closing the kiosk's window makes it exit and restart.
Loading pages are black for seconds, not a whole turn; an empty workspace shows the wallpaper.
"""
import os
import select
import subprocess
import sys


def blank():
    """The screen is black, bar aside (on the left or at the top: the first tenth of the width and height)."""
    shot = subprocess.run(["grim", "-s", "0.05", "-t", "ppm", "-"], capture_output=True).stdout
    try:
        magic, size, _, pixels = shot.split(b"\n", 3)  # P6, "<w> <h>", 255, RGB rows
        w, h = map(int, size.split())
    except ValueError:
        return False
    row, skip = w * 3, w // 10 * 3
    rows = range(h // 10 * row, len(pixels), row)
    return magic == b"P6" and max(max(pixels[i + skip:i + row]) for i in rows) < 16


interval = float(sys.argv[1]) if len(sys.argv) > 1 else 60.0
events = subprocess.Popen(["swaymsg", "-t", "subscribe", "-m", '["workspace"]'], stdout=subprocess.PIPE)
fd = events.stdout.fileno()
while True:
    if not select.select([fd], [], [], interval)[0]:
        if blank():
            print(f"slideshow: blank for {interval:.0f} s, closing the workspace's windows", file=sys.stderr, flush=True)
            subprocess.run(["swaymsg", "-q", "[workspace=__focused__] kill"])
        subprocess.run(["swaymsg", "-q", "workspace", "next_on_output"])
    elif not os.read(fd, 65536):  # unbuffered: a burst of events is read whole; empty: sway is gone
        sys.exit(1)
