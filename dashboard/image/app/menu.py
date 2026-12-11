#!/usr/bin/env python3
"""The node's power menu: its page and window, and the actions it offers for this node.

    menu.py <app_id> <port>

Serves menu.html and its API on 127.0.0.1:<port>, and opens the page with kiosk.py as a window with <app_id>,
which sway keeps in its scratchpad: POST /api/toggle (sway's binding for the power button) shows or hides it.

    GET  /api/state         the node, its network, battery and USB-C port, and the running operation
    POST /api/close         hide the window
    POST /api/drain         cordon and evict; /api/cancel stops it and uncordons; /api/uncordon
    POST /api/reboot        Talos reboot, /api/poweroff Talos shutdown: Talos drains first, cordoning the
                            node so it uncordons it after the next boot
    POST /api/data-role     {"role": "host" | "device"}: the port's USB data role
    POST /api/power-role    {"role": "source" | "sink"}: source powers the adapter from the battery (the
                            charger's USB input suspended, VBUS on); refused while a charger feeds the port.
                            Back to sink by itself at the battery floor

NODE_NAME, NODE_IP (for Talos), CLUSTER (shown), TALOSCONFIG (enables reboot and power off), BATTERY_FLOOR
(%, default 20), BATTERY_MAH (default 4030) and DRAW_MA (the draw on battery when not measured, default 360).
"""
import glob
import json
import os
import socket
import ssl
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

HERE = os.path.dirname(os.path.abspath(__file__))
SA = "/var/run/secrets/kubernetes.io/serviceaccount"
NODE, NODE_IP, CLUSTER = os.environ["NODE_NAME"], os.environ.get("NODE_IP", ""), os.environ.get("CLUSTER", "")
TALOSCONFIG = os.environ.get("TALOSCONFIG", "")
FLOOR = int(os.environ.get("BATTERY_FLOOR", "20"))
BATTERY_MAH = int(os.environ.get("BATTERY_MAH", "4030"))
DRAW_MA = int(os.environ.get("DRAW_MA", "360"))
RUN = os.environ.get("XDG_RUNTIME_DIR", "/run/dashboard")
APP_ID = sys.argv[1] if len(sys.argv) > 1 else "menu"
PORT = int(sys.argv[2]) if len(sys.argv) > 2 else 18091


# --- sysfs: the battery, the charger, the USB-C port ---------------------------------------------------------

def read(path, default=None):
    try:
        with open(path) as f:
            return f.read().strip()
    except OSError:
        return default


def write(path, value):
    with open(path, "w") as f:
        f.write(value)


def supply(kind):
    """The power supply of this type: Battery, or USB (the charger)."""
    return next((d for d in glob.glob("/sys/class/power_supply/*") if read(f"{d}/type") == kind), None)


BATTERY, CHARGER = supply("Battery"), supply("USB")
ROLE = next(iter(glob.glob("/sys/class/usb_role/*/role")), None)
VBUS = next(iter(glob.glob("/sys/bus/platform/drivers/reg-userspace-consumer/*/state")), None)


def sourcing():
    return VBUS is not None and read(VBUS) == "enabled"


def usbin_mv():
    """The USB input voltage, from the PMIC's ADC: the charger's "online" goes 0 while its input is suspended."""
    for label in glob.glob("/sys/bus/iio/devices/*/in_*_label"):
        if read(label) == "usbin_v":
            ch = label[:-len("_label")]
            return int(int(read(f"{ch}_raw", "0")) * float(read(f"{ch}_scale", "0")) / 1000)
    return None


def charger_present():
    """A charger feeds the port. Unknown while the phone sources (its own VBUS is on the input): not present."""
    if CHARGER is None or sourcing():
        return False
    mv = usbin_mv()
    return mv > 4000 if mv is not None else read(f"{CHARGER}/online") == "1"


def battery():
    pct = int(read(f"{BATTERY}/capacity", "0"))
    current = int(read(f"{BATTERY}/current_now", "0")) // 1000  # mA, negative: discharging
    status = read(f"{BATTERY}/status", "")
    if sourcing() or not charger_present():
        state = "on battery"
    else:
        state = {"Charging": "charging", "Full": "full"}.get(status, "held")
    draw = -current if state == "on battery" and current < -50 else DRAW_MA
    minutes = (max(0, pct - FLOOR) * BATTERY_MAH * 60 // (100 * draw)) if state == "on battery" else None
    return {"percent": pct, "voltage": round(int(read(f"{BATTERY}/voltage_now", "0")) / 1e6, 2),
            "current_ma": current, "state": state, "floor": FLOOR, "minutes_to_floor": minutes}


def set_power_role(role):
    if role == "source":
        if VBUS is None:
            raise Conflict("this kernel can't power the port")
        if charger_present():
            raise Conflict("Unplug the charger from the adapter first")
        if int(read(f"{BATTERY}/capacity", "0")) <= FLOOR:
            raise Conflict(f"Battery at or below {FLOOR} %")
        write(f"{CHARGER}/status", "0")  # the charger mustn't draw from the phone's own VBUS
        try:
            write(VBUS, "enabled")
        except OSError as e:
            write(f"{CHARGER}/status", "1")
            raise Conflict(f"VBUS didn't come up: {e.strerror}")
    elif role == "sink":
        if VBUS is not None:
            write(VBUS, "disabled")
        write(f"{CHARGER}/status", "1")
    else:
        raise Conflict(f"unknown power role {role!r}")


def set_data_role(role):
    if role not in ("host", "device"):
        raise Conflict(f"unknown data role {role!r}")
    if ROLE is None:
        raise Conflict("no USB role switch")
    write(ROLE, role)


def network():
    def up(i):
        return read(f"/sys/class/net/{i}/carrier") == "1"
    links = sorted(os.listdir("/sys/class/net"))
    eth = next((i for i in links if i.startswith(("eth", "en")) and up(i)), None)
    link, iface = ("ethernet", eth) if eth else ("usb", "usb0") if up("usb0") else (None, None)
    speed = read(f"/sys/class/net/{iface}/speed") if iface else None
    return {"link": link, "speed": int(speed) if speed and speed.isdigit() else None, "address": NODE_IP,
            "api": API.reachable}


# --- the Kubernetes API, as this pod's service account --------------------------------------------------------

class Conflict(Exception):
    pass


class Kube:
    def __init__(self):
        self.base = f"https://{os.environ['KUBERNETES_SERVICE_HOST']}:{os.environ['KUBERNETES_SERVICE_PORT']}"
        self.ctx = ssl.create_default_context(cafile=f"{SA}/ca.crt")
        self.reachable = False

    def __call__(self, method, path, body=None, ctype="application/json"):
        req = urllib.request.Request(self.base + path, method=method,
                                     data=json.dumps(body).encode() if body is not None else None,
                                     headers={"Authorization": "Bearer " + read(f"{SA}/token", ""),
                                              "Content-Type": ctype, "Accept": "application/json"})
        try:
            with urllib.request.urlopen(req, context=self.ctx, timeout=5) as r:
                self.reachable = True
                return json.load(r)
        except urllib.error.HTTPError:
            self.reachable = True
            raise
        except (OSError, socket.timeout):
            self.reachable = False
            raise

    def node(self):
        return self("GET", f"/api/v1/nodes/{NODE}")

    def cordon(self, on):
        self("PATCH", f"/api/v1/nodes/{NODE}", {"spec": {"unschedulable": on}}, "application/strategic-merge-patch+json")
        NODE_CACHE["at"] = 0.0  # the next state shows it

    def movable(self):
        """The pods a drain moves: not DaemonSets', not static, not finished."""
        pods = self("GET", f"/api/v1/pods?fieldSelector=spec.nodeName%3D{NODE}")["items"]
        return [p for p in pods
                if not any(o.get("kind") == "DaemonSet" for o in p["metadata"].get("ownerReferences", []))
                and "kubernetes.io/config.mirror" not in p["metadata"].get("annotations", {})
                and p["status"].get("phase") not in ("Succeeded", "Failed")], len(pods)

    def evict(self, p):
        ns, name = p["metadata"]["namespace"], p["metadata"]["name"]
        try:
            self("POST", f"/api/v1/namespaces/{ns}/pods/{name}/eviction",
                 {"apiVersion": "policy/v1", "kind": "Eviction", "metadata": {"name": name, "namespace": ns}})
        except urllib.error.HTTPError as e:
            if e.code not in (404, 429):  # gone already; a disruption budget: retried
                raise


API = Kube()


def by_namespace(pods):
    out = {}
    for p in pods:
        out[p["metadata"]["namespace"]] = out.get(p["metadata"]["namespace"], 0) + 1
    return out


# --- operations: drain, reboot, power off --------------------------------------------------------------------

OP = {"op": None}
LOCK = threading.Lock()


def start(kind):
    with LOCK:
        if OP["op"] and OP["op"]["step"] not in ("done", "failed"):
            raise Conflict(f"a {OP['op']['kind']} is running")
        if kind in ("reboot", "poweroff") and not TALOSCONFIG:
            raise Conflict("no Talos API access for this node")
        # the counts from the last look at the node, until the operation's own: the page shows them at once
        pods = (NODE_CACHE["state"] or {}).get("pods") or {}
        op = OP["op"] = {"kind": kind, "step": "draining", "pods_total": pods.get("movable"),
                         "pods_left": pods.get("movable"), "by_namespace": dict(pods.get("by_namespace", {})),
                         "started": int(time.time()), "error": None, "cancel": False}
    threading.Thread(target=run, args=(op,), daemon=True).start()


def run(op):
    try:
        if op["kind"] == "drain":
            API.cordon(True)
        else:  # Talos cordons (marking it its own, to uncordon after boot) and drains, then shuts down
            subprocess.run(["talosctl", "--talosconfig", TALOSCONFIG, "-n", NODE_IP,
                            "reboot" if op["kind"] == "reboot" else "shutdown", "--wait=false"],
                           check=True, capture_output=True, text=True, timeout=60)
        deadline = time.time() + 600
        while not op["cancel"] and time.time() < deadline:
            try:
                pods, _ = API.movable()
            except (OSError, urllib.error.HTTPError):
                if op["kind"] == "drain":
                    raise
                break  # Talos is stopping this node: its pods, the API's reachability with them
            op.update(pods_left=len(pods), by_namespace=by_namespace(pods))
            if op["pods_total"] is None or op["pods_total"] < len(pods):
                op["pods_total"] = len(pods)
            if not pods:
                break
            if op["kind"] == "drain":
                for p in pods:
                    API.evict(p)
            time.sleep(3)
        if op["cancel"]:
            API.cordon(False)
            op["step"] = "done"
        elif op["pods_left"] and op["kind"] == "drain":
            raise RuntimeError(f"{op['pods_left']} pods still here after 10 min")
        else:
            op["step"] = "done" if op["kind"] == "drain" else "shutting-down"
    except subprocess.CalledProcessError as e:
        op.update(step="failed", error=(e.stderr or str(e)).strip().splitlines()[-1])
    except Exception as e:  # the page shows it; the API server or Talos said no
        op.update(step="failed", error=str(e))
    op["ended"] = time.time()


def operation():
    """The running operation; a finished one for 2 min more (the page shows how it ended), then none."""
    op = OP["op"]
    if op and op["step"] in ("done", "failed") and time.time() - op.get("ended", time.time()) > 120:
        OP["op"] = op = None
    return {k: v for k, v in op.items() if k not in ("cancel", "ended")} if op else None


NODE_CACHE = {"at": 0.0, "state": None}


def node_state():
    """The node and its pods, at most every 3 s: the page polls every second."""
    if time.time() - NODE_CACHE["at"] < 3 and NODE_CACHE["state"]:
        return NODE_CACHE["state"]
    NODE_CACHE.update(at=time.time(), state=fetch_node())
    return NODE_CACHE["state"]


def fetch_node():
    try:
        n = API.node()
        pods, total = API.movable()
    except (OSError, urllib.error.HTTPError):
        return {"name": NODE, "cluster": CLUSTER, "ready": None, "cordoned": None, "talos_version": None,
                "pods": None}
    ready = next((c["status"] == "True" for c in n["status"].get("conditions", []) if c["type"] == "Ready"), False)
    os_image = n["status"].get("nodeInfo", {}).get("osImage", "")
    return {"name": NODE, "cluster": CLUSTER, "ready": ready, "cordoned": bool(n["spec"].get("unschedulable")),
            "talos_version": os_image.split("(")[-1].rstrip(")") if "(" in os_image else None,
            "pods": {"total": total, "movable": len(pods), "by_namespace": by_namespace(pods)}}


# --- the window, through sway's IPC ---------------------------------------------------------------------------

SHOWN = {"n": 0}


def sway(*cmd):
    sock = max(glob.glob(f"{RUN}/sway-ipc.*.sock"), key=os.path.getmtime, default=None)
    if sock:
        return subprocess.run(["swaymsg", "-s", sock, *cmd], capture_output=True, text=True, timeout=5).stdout
    return ""


def visible():
    def walk(n):
        return (n.get("app_id") == APP_ID and n.get("visible")) or any(
            walk(c) for c in n.get("nodes", []) + n.get("floating_nodes", []))
    try:
        return walk(json.loads(sway("-t", "get_tree") or "{}"))
    except ValueError:
        return False


def show(on):
    w = f'[app_id="{APP_ID}"]'
    if on:
        SHOWN["n"] += 1
        sway(f"{w} scratchpad show, resize set width 100 ppt height 100 ppt, move position 0 0, focus")
    else:
        sway(f"{w} move scratchpad")


# --- the page and its API ------------------------------------------------------------------------------------

def state():
    return {"shown": SHOWN["n"], "node": node_state(), "network": network(), "battery": battery(),
            "usb": {"data_role": read(ROLE, "") if ROLE else None, "power_role": "source" if sourcing() else "sink",
                    "charger": charger_present()},
            "actions": {"reboot": bool(TALOSCONFIG), "poweroff": bool(TALOSCONFIG)}, "operation": operation()}


ACTIONS = {
    "/api/toggle": lambda b: show(not visible()),
    "/api/close": lambda b: show(False),
    "/api/drain": lambda b: start("drain"),
    "/api/reboot": lambda b: start("reboot"),
    "/api/poweroff": lambda b: start("poweroff"),
    "/api/uncordon": lambda b: API.cordon(False),
    "/api/data-role": lambda b: set_data_role(b.get("role")),
    "/api/power-role": lambda b: set_power_role(b.get("role")),
}


def cancel(_):
    op = OP["op"]
    if not op or op["kind"] != "drain" or op["step"] != "draining":
        raise Conflict("no drain to cancel")
    op["cancel"] = True


ACTIONS["/api/cancel"] = cancel


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/":
            self.send(200, "text/html; charset=utf-8", open(os.path.join(HERE, "menu.html"), "rb").read())
        elif self.path == "/api/state":
            self.send(200, "application/json", json.dumps(state()).encode())
        else:
            self.send(404, "text/plain", b"not found")

    def do_POST(self):
        action = ACTIONS.get(self.path)
        if not action:
            return self.send(404, "text/plain", b"not found")
        length = int(self.headers.get("Content-Length") or 0)
        try:
            body = json.loads(self.rfile.read(length) or b"{}") if length else {}
            action(body)
            self.send(200, "application/json", b'{"ok": true}')
        except (Conflict, OSError, urllib.error.HTTPError, ValueError) as e:
            self.send(409, "application/json", json.dumps({"error": str(e)}).encode())

    def send(self, code, ctype, body):
        self.send_response(code)
        self.send_header("Content-Type", ctype)
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass


def watch_floor():
    """Back to sink at the battery floor: the adapter loses power and the network drops, but the phone lives."""
    while True:
        time.sleep(15)
        if sourcing() and int(read(f"{BATTERY}/capacity", "100")) <= FLOOR:
            set_power_role("sink")


if __name__ == "__main__":
    server = ThreadingHTTPServer(("127.0.0.1", PORT), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    threading.Thread(target=watch_floor, daemon=True).start()
    # the window: the page in a kiosk window, which sway moves to its scratchpad; the menu ends with it
    kiosk = subprocess.run([sys.executable, os.path.join(HERE, "kiosk.py"), APP_ID, f"menu=http://127.0.0.1:{PORT}/"])
    sys.exit(kiosk.returncode)
