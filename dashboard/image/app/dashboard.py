#!/usr/bin/env python3
"""Cluster dashboards and a TRMNL screen for the phone: the pages and their state as JSON.

    /?cluster=<name>, /api/state?cluster=<name>   a cluster's nodes (usage from their kubelet summaries,
                                                  through the API server), pods and recent warnings
    /trmnl, /trmnl/image, /api/trmnl              the screen a TRMNL server has for this device
    /icons/<name>.svg                             the icons (cluster logos)

CLUSTERS (JSON) lists the clusters: [{"name": "aang"}, {"name": "zuko", "server": "https://...", "token":
"/path", "ca": "/path"}]; server, token and CA default to this pod's own cluster and service account. Tokens
are read on every request, so a rotated one is picked up. TRMNL_URL (the server), TRMNL_MAC and
TRMNL_KEY_FILE enable the TRMNL client.
"""
import hashlib
import json
import os
import ssl
import threading
import time
import urllib.parse
import urllib.request
from datetime import datetime, timedelta, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

HERE = os.path.dirname(os.path.abspath(__file__))
ICONS = os.path.join(HERE, "..", "icons")
PAGES = {"/": "dashboard.html", "/trmnl": "trmnl.html"}
SA = "/var/run/secrets/kubernetes.io/serviceaccount"
# at most one collection per cluster this often, however many pages poll: a small control plane notices
CACHE_S = 10.0
# a page reloads itself when the pages change (a new image)
PAGE_ID = hashlib.sha256(b"".join(open(os.path.join(HERE, p), "rb").read() for p in PAGES.values())).hexdigest()[:12]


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


def total(nodes, key):
    return {k: sum(n[key][k] for n in nodes) for k in ("used", "total")}


class Cluster:
    def __init__(self, name, server="https://kubernetes.default.svc", token=f"{SA}/token", ca=f"{SA}/ca.crt"):
        self.name, self.server, self.token = name, server, token
        self.ctx = ssl.create_default_context(cafile=ca)
        self.lock = threading.Lock()
        self.cached, self.at = None, 0.0

    def api(self, path):
        req = urllib.request.Request(self.server + path,
                                     headers={"Authorization": f"Bearer {open(self.token).read().strip()}"})
        with urllib.request.urlopen(req, context=self.ctx, timeout=5) as r:
            return json.load(r)

    def node_state(self, node):
        name = node["metadata"]["name"]
        info = node["status"]["nodeInfo"]
        cond = next((c for c in node["status"]["conditions"] if c["type"] == "Ready"), {})
        ready = cond.get("status") == "True"
        cap = node["status"]["capacity"]
        try:  # a node that's down has no kubelet to ask
            summary = self.api(f"/api/v1/nodes/{name}/proxy/stats/summary")["node"] if ready else {}
        except OSError:
            summary = {}
        fs = summary.get("fs", {})
        return {
            "name": name, "ready": ready, "os": info["osImage"], "kubelet": info["kubeletVersion"],
            "kernel": info["kernelVersion"], "arch": info["architecture"],
            "since": cond.get("lastTransitionTime", ""),  # in its current Ready state since
            "cpu": {"used": round(summary.get("cpu", {}).get("usageNanoCores", 0) / 1e9, 2),
                    "total": quantity(cap["cpu"])},
            "memory": {"used": summary.get("memory", {}).get("workingSetBytes", 0), "total": quantity(cap["memory"])},
            "disk": {"used": fs.get("usedBytes", 0), "total": fs.get("capacityBytes", 0)},
        }

    def collect(self):
        # resourceVersion=0: served from the API server's watch cache, not read through to etcd
        nodes = [self.node_state(n) for n in self.api("/api/v1/nodes?resourceVersion=0")["items"]]
        pods = [pod_state(p) for p in self.api("/api/v1/pods?resourceVersion=0")["items"]]
        for n in nodes:
            n["pods"] = sum(p["node"] == n["name"] and p["state"] != "stopped" for p in pods)
        recent = (datetime.now(timezone.utc) - timedelta(minutes=15)).strftime("%Y-%m-%dT%H:%M:%S")
        events = [e for e in self.api("/api/v1/events?fieldSelector=type%3DWarning&resourceVersion=0")["items"]
                  if (e.get("lastTimestamp") or e.get("eventTime") or "")[:19] >= recent]
        # about pods that still exist (rollouts leave warnings about the pods they replaced)
        names = {(p["namespace"], p["name"]) for p in pods}
        events = [e for e in events if e["involvedObject"].get("kind") != "Pod"
                  or (e["involvedObject"].get("namespace"), e["involvedObject"].get("name")) in names]
        events = sorted(events, key=lambda e: e.get("lastTimestamp") or e.get("eventTime"), reverse=True)[:4]
        return {
            "page": PAGE_ID,
            "cluster": {"name": self.name, "ready": sum(n["ready"] for n in nodes), "nodes": len(nodes),
                        "os": nodes[0]["os"] if nodes else "", "kubernetes": nodes[0]["kubelet"] if nodes else ""},
            "nodes": nodes,
            "cpu": total(nodes, "cpu"),
            "memory": total(nodes, "memory"),
            "disk": total(nodes, "disk"),
            "pods": pods,
            "events": [{"reason": e.get("reason", ""), "object": e["involvedObject"].get("name", ""),
                        "time": e.get("lastTimestamp") or e.get("eventTime"),
                        "message": e.get("message", "")[:140]} for e in events],
        }

    def state(self):
        with self.lock:  # one collection at a time, however many pages poll
            if self.cached is None or time.monotonic() - self.at > CACHE_S:
                try:
                    self.cached = self.collect()
                except Exception as e:  # keep serving the last good state; the page shows the error
                    self.cached = {**(self.cached or {"page": PAGE_ID, "cluster": {"name": self.name}}),
                                   "error": str(e)}
                self.at = time.monotonic()
            return self.cached


class Trmnl:
    """Polls a TRMNL server like a TRMNL device does, keeping the latest screen."""

    def __init__(self, url, mac, key_file):
        self.url, self.mac, self.key_file = url.rstrip("/"), mac, key_file
        self.image, self.version, self.error = None, 0, None

    def get(self, url, headers=None):
        # an own User-Agent: a server behind Cloudflare rejects Python's default one
        headers = {"User-Agent": "pyxis-dashboard-trmnl/1", **(headers or {})}
        with urllib.request.urlopen(urllib.request.Request(url, headers=headers), timeout=30) as r:
            return r.read()

    def poll(self):
        key = open(self.key_file).read().strip()
        display = json.loads(self.get(f"{self.url}/api/display", {"ID": self.mac, "Access-Token": key}))
        image = self.get(urllib.parse.urljoin(self.url + "/", display["image_url"]))
        if image != self.image:
            self.image, self.version = image, self.version + 1
        self.error = None
        return max(60, int(display.get("refresh_rate") or 900))

    def run(self):
        while True:
            try:
                wait = self.poll()
            except Exception as e:  # keep the last screen; retry soon
                self.error, wait = str(e), 60
            time.sleep(wait)


CLUSTERS = {c["name"]: Cluster(**c) for c in json.loads(os.environ.get("CLUSTERS", '[{"name": "cluster"}]'))}
TRMNL = (Trmnl(os.environ["TRMNL_URL"], os.environ["TRMNL_MAC"], os.environ["TRMNL_KEY_FILE"])
         if os.environ.get("TRMNL_URL") else None)


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        url = urllib.parse.urlsplit(self.path)
        query = dict(urllib.parse.parse_qsl(url.query))
        if url.path == "/api/state":
            cluster = CLUSTERS.get(query.get("cluster")) or next(iter(CLUSTERS.values()))
            self.send(200, "application/json", json.dumps(cluster.state()).encode())
        elif url.path == "/api/trmnl" and TRMNL:
            self.send(200, "application/json",
                      json.dumps({"page": PAGE_ID, "version": TRMNL.version, "error": TRMNL.error}).encode())
        elif url.path == "/trmnl/image" and TRMNL and TRMNL.image:
            self.send(200, "image/png", TRMNL.image)
        elif url.path.startswith("/icons/") and os.path.basename(url.path) in os.listdir(ICONS):
            self.send(200, "image/svg+xml", open(os.path.join(ICONS, os.path.basename(url.path)), "rb").read())
        elif url.path in PAGES:
            self.send(200, "text/html; charset=utf-8", open(os.path.join(HERE, PAGES[url.path]), "rb").read())
        elif url.path == "/healthz":
            self.send(200, "text/plain", b"ok")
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
    if TRMNL:
        threading.Thread(target=TRMNL.run, daemon=True).start()
    ThreadingHTTPServer(("", 8080), Handler).serve_forever()
