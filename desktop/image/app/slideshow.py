#!/usr/bin/env python3
"""Workspace slideshow: when no workspace switch happened for a while, show the next workspace.

    slideshow.py [seconds per workspace, default 60]

Any switch (a tap on the bar, or the slideshow's own) restarts the countdown. Run it from sway (`exec`):
swaymsg finds sway through SWAYSOCK; when sway goes away, so does this.
"""
import os
import select
import subprocess
import sys

interval = float(sys.argv[1]) if len(sys.argv) > 1 else 60.0
events = subprocess.Popen(["swaymsg", "-t", "subscribe", "-m", '["workspace"]'], stdout=subprocess.PIPE)
fd = events.stdout.fileno()
while True:
    if not select.select([fd], [], [], interval)[0]:
        subprocess.run(["swaymsg", "-q", "workspace", "next_on_output"])
    elif not os.read(fd, 65536):  # unbuffered: a burst of events is read whole; empty: sway is gone
        sys.exit(1)
