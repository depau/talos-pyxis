#!/usr/bin/env python3
"""Ambient light -> backlight, eased; publishes the reading for the sidebar and the dashboard.

The light sensor sits behind the aDSP sensor core: ssccli (libssc) streams its readings over QRTR, which
needs the host network namespace. It reports on change, so ssccli is restarted after a quiet spell to get a
fresh reading anyway.
"""
import glob
import json
import math
import os
import re
import select
import subprocess
import time

RUN = "/run/desktop"
BACKLIGHT = os.path.dirname(glob.glob("/sys/class/backlight/*/brightness")[0])
MAX = int(open(f"{BACKLIGHT}/max_brightness").read())
LUX_FULL = 2000.0  # full brightness from here up
MIN_LEVEL = 0.02   # never darker than this fraction of MAX
GAMMA = 1.6        # perceived brightness is far from linear in the panel's level
QUIET = 4.0        # seconds without a reading before ssccli is restarted
EASE = 0.9         # seconds per brightness transition
LEVELS = [(10, "dark"), (60, "dim"), (400, "indoor"), (2000, "bright"), (math.inf, "sun")]


def level_for(lux):
    return next(name for limit, name in LEVELS if lux < limit)


def target_for(lux):
    f = math.log10(1 + lux) / math.log10(1 + LUX_FULL)
    return round(MAX * max(MIN_LEVEL, min(1.0, f) ** GAMMA))


def write_json(name, data):
    tmp = f"{RUN}/.{name}.tmp"
    with open(tmp, "w") as f:
        json.dump(data, f)
    os.replace(tmp, f"{RUN}/{name}")


def set_brightness(value):
    with open(f"{BACKLIGHT}/brightness", "w") as f:
        f.write(str(value))


def ease_to(start, end):
    """Cubic ease-in-out from start to end, ~50 steps per second."""
    steps = max(1, int(EASE * 50))
    for i in range(1, steps + 1):
        t = i / steps
        k = 4 * t ** 3 if t < 0.5 else 1 - (-2 * t + 2) ** 3 / 2
        set_brightness(round(start + (end - start) * k))
        time.sleep(EASE / steps)


def publish(lux, brightness):
    pct = round(100 * brightness / MAX)
    level = level_for(lux)
    write_json("lux.json", {"lux": round(lux, 1), "level": level, "brightness": pct})
    write_json("lux-bar.json", {"text": "\uf185", "class": level, "percentage": pct})


def readings():
    """Yield lux readings forever; restart ssccli when it has been quiet for a while."""
    pattern = re.compile(r"measurement: ([0-9.]+) Lux")
    while True:
        proc = subprocess.Popen(["ssccli", "--sensor", "light", "--timeout", "86400"],
                                stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
        try:
            while select.select([proc.stdout], [], [], QUIET)[0]:
                line = proc.stdout.readline()
                if not line:
                    break
                m = pattern.search(line)
                if m:
                    yield float(m.group(1))
        finally:
            proc.kill()
            proc.wait()


def main():
    os.makedirs(RUN, exist_ok=True)
    # (actual_brightness reads EINVAL on this panel)
    current = int(open(f"{BACKLIGHT}/brightness").read())
    smoothed = None
    for lux in readings():
        # follow big changes at once (a hand over the sensor, a light switched on), smooth the jitter
        if smoothed is None or abs(lux - smoothed) > 0.5 * max(smoothed, 5):
            smoothed = lux
        else:
            smoothed += 0.4 * (lux - smoothed)
        target = target_for(smoothed)
        if abs(target - current) > 0.03 * MAX:
            ease_to(current, target)
            current = target
        publish(smoothed, current)


if __name__ == "__main__":
    main()
