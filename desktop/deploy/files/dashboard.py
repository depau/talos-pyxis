#!/usr/bin/env python3
"""Small cluster dashboard for the phone's screen: the page, its state as JSON, and a health dot for the sidebar.

Reads the Kubernetes API with the pod's service account (read-only): every node's usage from its kubelet summary
(through the API server), totals across nodes, pods and recent warnings. Battery and ambient light are this
phone's: host sysfs and the light-sensor daemon.
"""
import hashlib
import json
import os
import ssl
import time
from datetime import datetime, timedelta, timezone
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

SA = "/var/run/secrets/kubernetes.io/serviceaccount"
API = "https://kubernetes.default.svc"
CTX = ssl.create_default_context(cafile=f"{SA}/ca.crt")
PAGE = os.path.join(os.path.dirname(os.path.abspath(__file__)), "dashboard.html")
SYS = "/host/sys/class/power_supply"
CLUSTER = os.environ.get("CLUSTER_NAME", "cluster")
CACHE_S = 2.0
PAGE_ID = hashlib.sha256(open(PAGE, "rb").read()).hexdigest()[:12]  # the page reloads when this changes
_cache = {"at": 0.0, "state": None}


def api(path):
    token = open(f"{SA}/token").read()
    req = urllib.request.Request(API + path, headers={"Authorization": f"Bearer {token}"})
    with urllib.request.urlopen(req, context=CTX, timeout=5) as r:
        return json.load(r)


def read(path, default=None):
    try:
        return open(path).read().strip()
    except OSError:
        return default


def quantity(q):
    """Kubernetes quantity (CPU cores or bytes) as a number."""
    units = {"n": 1e-9, "u": 1e-6, "m": 1e-3, "Ki": 2**10, "Mi": 2**20, "Gi": 2**30, "Ti": 2**40,
             "k": 1e3, "M": 1e6, "G": 1e9}
    for u in sorted(units, key=len, reverse=True):
        if q.endswith(u):
            return float(q[: -len(u)]) * units[u]
    return float(q)


def pod_state(p):
    statuses = p["status"].get("containerStatuses", [])
    waiting = [s["state"]["waiting"]["reason"] for s in statuses if "waiting" in s.get("state", {})]
    ready = sum(1 for s in statuses if s.get("ready"))
    phase = p["status"].get("phase", "Unknown")
    # finished pods (a Deployment's pod from before a reboot, completed jobs) are history, not failures
    if phase in ("Failed", "Succeeded"):
        state = "stopped"
    elif any(r in ("CrashLoopBackOff", "ImagePullBackOff", "ErrImagePull") for r in waiting):
        state = "bad"
    else:
        state = "ok" if phase == "Running" and ready == len(statuses) else "pending"
    return {
        "name": p["metadata"]["name"],
        "namespace": p["metadata"]["namespace"],
        "node": p["spec"].get("nodeName", ""),
        "phase": phase,
        "ready": f"{ready}/{len(statuses)}",
        "restarts": sum(s.get("restartCount", 0) for s in statuses),
        "reason": waiting[0] if waiting else "",
        "state": state,
    }


def node_state(node):
    name = node["metadata"]["name"]
    info = node["status"]["nodeInfo"]
    cond = next((c for c in node["status"]["conditions"] if c["type"] == "Ready"), {})
    ready = cond.get("status") == "True"
    cap = node["status"]["capacity"]
    try:  # a node that's down has no kubelet to ask
        summary = api(f"/api/v1/nodes/{name}/proxy/stats/summary")["node"] if ready else {}
    except OSError:
        summary = {}
    fs = summary.get("fs", {})
    return {
        "name": name, "ready": ready, "os": info["osImage"], "kubelet": info["kubeletVersion"],
        "kernel": info["kernelVersion"], "arch": info["architecture"],
        "since": cond.get("lastTransitionTime", ""),  # in its current Ready state since
        "cpu": {"used": round(summary.get("cpu", {}).get("usageNanoCores", 0) / 1e9, 2), "total": quantity(cap["cpu"])},
        "memory": {"used": summary.get("memory", {}).get("workingSetBytes", 0), "total": quantity(cap["memory"])},
        "disk": {"used": fs.get("usedBytes", 0), "total": fs.get("capacityBytes", 0)},
    }


def total(nodes, key):
    return {k: sum(n[key][k] for n in nodes) for k in ("used", "total")}


def collect():
    nodes = [node_state(n) for n in api("/api/v1/nodes")["items"]]
    pods = [pod_state(p) for p in api("/api/v1/pods")["items"]]
    for n in nodes:
        n["pods"] = sum(p["node"] == n["name"] and p["state"] != "stopped" for p in pods)
    recent = (datetime.now(timezone.utc) - timedelta(minutes=15)).strftime("%Y-%m-%dT%H:%M:%S")
    events = [e for e in api("/api/v1/events?fieldSelector=type%3DWarning")["items"]
              if (e.get("lastTimestamp") or e.get("eventTime") or "")[:19] >= recent]
    # about pods that still exist (rollouts leave warnings about the pods they replaced)
    names = {(p["namespace"], p["name"]) for p in pods}
    events = [e for e in events if e["involvedObject"].get("kind") != "Pod"
              or (e["involvedObject"].get("namespace"), e["involvedObject"].get("name")) in names]
    events = sorted(events, key=lambda e: e.get("lastTimestamp") or e.get("eventTime"), reverse=True)[:4]
    battery = {
        "percent": int(read(f"{SYS}/qcom-battery/capacity", "0")),
        "status": read(f"{SYS}/qcom-battery/status", "Unknown"),
        "plugged": read(f"{SYS}/pm660-charger/online") == "1",
        "current_ma": round(int(read(f"{SYS}/qcom-battery/current_now", "0")) / 1000),
    }
    try:
        light = json.load(open("/run/desktop/lux.json"))
    except (OSError, ValueError):
        light = None
    uptime = float(read("/proc/uptime", "0 0").split()[0])  # this phone's
    return {
        "page": PAGE_ID,
        "cluster": {"name": CLUSTER, "ready": sum(n["ready"] for n in nodes), "nodes": len(nodes),
                    "os": nodes[0]["os"] if nodes else "", "kubernetes": nodes[0]["kubelet"] if nodes else ""},
        "nodes": nodes,
        "cpu": total(nodes, "cpu"),
        "memory": total(nodes, "memory"),
        "disk": total(nodes, "disk"),
        "phone": {"name": os.environ.get("NODE_NAME", ""), "uptime": uptime},
        "pods": pods,
        "events": [{"reason": e.get("reason", ""), "object": e["involvedObject"].get("name", ""),
                    "time": e.get("lastTimestamp") or e.get("eventTime"),
                    "message": e.get("message", "")[:140]} for e in events],
        "battery": battery,
        "light": light,
    }


def state():
    now = time.monotonic()
    if _cache["state"] is None or now - _cache["at"] > CACHE_S:
        try:
            _cache["state"] = collect()
        except Exception as e:  # keep serving the last good state; the page shows the error
            _cache["state"] = {**(_cache["state"] or {}), "error": str(e)}
        _cache["at"] = now
    return _cache["state"]


def health():
    s = state()
    if "error" in s or not s.get("cluster", {}).get("ready"):
        return {"text": "\uf111", "class": "down"}
    bad = [p for p in s["pods"] if p["state"] == "bad"]
    degraded = s["cluster"]["ready"] < s["cluster"]["nodes"]
    return {"text": "\uf111", "class": "warn" if bad or degraded else "ok"}


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/api/state":
            self.send(200, "application/json", json.dumps(state()).encode())
        elif self.path == "/api/health":
            self.send(200, "application/json", json.dumps(health()).encode())
        elif self.path in ("/", "/index.html"):
            self.send(200, "text/html; charset=utf-8", open(PAGE, "rb").read())
        else:
            self.send(404, "text/plain", b"not found")

    def send(self, code, ctype, body):
        self.send_response(code)
        self.send_header("Content-Type", ctype)
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass


if __name__ == "__main__":
    ThreadingHTTPServer(("", 8080), Handler).serve_forever()
