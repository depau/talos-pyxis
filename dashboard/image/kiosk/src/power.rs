//! The power menu's backend: the node, its network, battery and USB-C port, drain and uncordon, reboot and power
//! off through Talos, and the menu window's place in sway's scratchpad.
//!
//! Its API, on the address in the menu's url (127.0.0.1:<port>), for sway's power-button binding:
//!
//!     GET  /api/state         the node, its network, battery and USB-C port, and the running operation
//!     POST /api/toggle        show or hide the window; /api/close hides it
//!     POST /api/drain         cordon and evict; /api/cancel stops it and uncordons; /api/uncordon
//!     POST /api/reboot        Talos reboot, /api/poweroff Talos shutdown: Talos drains first, cordoning the
//!                             node so it uncordons it after the next boot
//!     POST /api/data-role     {"role": "host" | "device"}: the port's USB data role
//!     POST /api/power-role    {"role": "source" | "sink"}: source powers the adapter from the battery (the
//!                             charger's USB input suspended, VBUS on); refused while a charger feeds the port.
//!                             Back to sink by itself at the battery floor
//!
//! NODE_NAME, NODE_IP (for Talos), CLUSTER (shown), TALOSCONFIG (enables reboot and power off), BATTERY_FLOOR
//! (%, default 20), BATTERY_MAH (default 4030) and DRAW_MA (the draw on battery when not measured, default 360).
//! PYXIS_ROOT, for tests only, is prepended to /sys and the service account's paths.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use std::{fs, io, thread};

use serde_json::{Map, Value, json};

const SA: &str = "/var/run/secrets/kubernetes.io/serviceaccount";

struct Cfg {
    root: String,
    node: String,
    node_ip: String,
    cluster: String,
    talosconfig: String,
    floor: i64,
    battery_mah: i64,
    draw_ma: i64,
    run: String,
    battery: Option<String>,
    charger: Option<String>,
    role: Option<String>,
    vbus: Option<String>,
}

fn env(k: &str, default: &str) -> String {
    std::env::var(k).unwrap_or_else(|_| default.into())
}

static C: LazyLock<Cfg> = LazyLock::new(|| {
    let root = env("PYXIS_ROOT", "");
    let host = |p: &str| format!("{root}{p}");
    let supply = |kind: &str| entries(&host("/sys/class/power_supply")).into_iter().find(|d| read(&format!("{d}/type")).as_deref() == Some(kind));
    let first = |dir: &str, file: &str| entries(&host(dir)).into_iter().map(|d| format!("{d}/{file}")).find(|p| fs::metadata(p).is_ok());
    Cfg {
        node: std::env::var("NODE_NAME").expect("NODE_NAME"),
        node_ip: env("NODE_IP", ""),
        cluster: env("CLUSTER", ""),
        talosconfig: env("TALOSCONFIG", ""),
        floor: env("BATTERY_FLOOR", "20").parse().expect("BATTERY_FLOOR"),
        battery_mah: env("BATTERY_MAH", "4030").parse().expect("BATTERY_MAH"),
        draw_ma: env("DRAW_MA", "360").parse().expect("DRAW_MA"),
        run: env("XDG_RUNTIME_DIR", "/run/dashboard"),
        battery: supply("Battery"),
        charger: supply("USB"),
        role: first("/sys/class/usb_role", "role"),
        vbus: first("/sys/bus/platform/drivers/reg-userspace-consumer", "state"),
        root,
    }
});

static APP_ID: OnceLock<String> = OnceLock::new();

fn host(p: &str) -> String {
    format!("{}{p}", C.root)
}

fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs_f64()
}

// --- sysfs: the battery, the charger, the USB-C port ---------------------------------------------------------

fn read(path: &str) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_string())
}

/// a number from sysfs, `default` when unreadable (Python's int() would raise on garbage: 0 here)
fn num(path: &str, default: i64) -> i64 {
    read(path).map_or(default, |s| s.parse().unwrap_or(0))
}

/// An OSError's message, as Python words it.
fn oserr(e: &io::Error, path: &str) -> String {
    let msg = e.to_string();
    let msg = msg.split(" (os error").next().unwrap_or(&msg);
    match e.raw_os_error() {
        Some(n) => format!("[Errno {n}] {msg}: '{path}'"),
        None => msg.to_string(),
    }
}

fn strerror(e: &io::Error) -> String {
    let msg = e.to_string();
    msg.split(" (os error").next().unwrap_or(&msg).to_string()
}

fn write(path: &str, value: &str) -> Result<(), io::Error> {
    fs::write(path, value)
}

fn write_or(path: &str, value: &str) -> Result<(), String> {
    write(path, value).map_err(|e| oserr(&e, path))
}

/// The entries of a directory (a shell glob's `dir/*`), in directory order.
fn entries(dir: &str) -> Vec<String> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| !n.starts_with('.'))
        .map(|n| format!("{dir}/{n}"))
        .collect()
}

/// `<base>/<file>`; "None/<file>", which doesn't exist, when there is no such supply.
fn at(base: &Option<String>, file: &str) -> String {
    format!("{}/{file}", base.as_deref().unwrap_or("None"))
}

fn sourcing() -> bool {
    C.vbus.as_deref().is_some_and(|v| read(v).as_deref() == Some("enabled"))
}

/// The USB input voltage, from the PMIC's ADC: the charger's "online" goes 0 while its input is suspended.
fn usbin_mv() -> Option<i64> {
    for dev in entries(&host("/sys/bus/iio/devices")) {
        for label in entries(&dev) {
            let name = label.rsplit('/').next().unwrap_or("");
            if !(name.starts_with("in_") && name.ends_with("_label")) || read(&label).as_deref() != Some("usbin_v") {
                continue;
            }
            let ch = &label[..label.len() - "_label".len()];
            let raw = read(&format!("{ch}_raw")).unwrap_or("0".into()).parse::<i64>().unwrap_or(0);
            let scale = read(&format!("{ch}_scale")).unwrap_or("0".into()).parse::<f64>().unwrap_or(0.0);
            return Some((raw as f64 * scale / 1000.0) as i64);
        }
    }
    None
}

/// A charger feeds the port. Unknown while the phone sources (its own VBUS is on the input): not present.
fn charger_present() -> bool {
    if C.charger.is_none() || sourcing() {
        return false;
    }
    match usbin_mv() {
        Some(mv) => mv > 4000,
        None => read(&at(&C.charger, "online")).as_deref() == Some("1"),
    }
}

fn battery() -> Value {
    let pct = num(&at(&C.battery, "capacity"), 0);
    let current = num(&at(&C.battery, "current_now"), 0).div_euclid(1000); // mA, negative: discharging
    let status = read(&at(&C.battery, "status")).unwrap_or_default();
    let state = if sourcing() || !charger_present() {
        "on battery"
    } else {
        match status.as_str() {
            "Charging" => "charging",
            "Full" => "full",
            _ => "held",
        }
    };
    let draw = if state == "on battery" && current < -50 { -current } else { C.draw_ma };
    let minutes = (state == "on battery").then(|| ((pct - C.floor).max(0) * C.battery_mah * 60).div_euclid(100 * draw));
    let voltage = (num(&at(&C.battery, "voltage_now"), 0) as f64 / 1e6 * 100.0).round() / 100.0;
    json!({"percent": pct, "voltage": voltage, "current_ma": current, "state": state, "floor": C.floor,
           "minutes_to_floor": minutes})
}

/// Python's repr() of a JSON value, for messages.
fn repr(v: &Value) -> String {
    match v {
        Value::String(s) => format!("'{s}'"),
        Value::Null => "None".into(),
        v => v.to_string(),
    }
}

fn set_power_role(role: &Value) -> Result<(), String> {
    match role.as_str() {
        Some("source") => {
            let Some(vbus) = &C.vbus else { return Err("this kernel can't power the port".into()) };
            if charger_present() {
                return Err("Unplug the charger from the adapter first".into());
            }
            if num(&at(&C.battery, "capacity"), 0) <= C.floor {
                return Err(format!("Battery at or below {} %", C.floor));
            }
            write_or(&at(&C.charger, "status"), "0")?; // the charger mustn't draw from the phone's own VBUS
            if let Err(e) = write(vbus, "enabled") {
                write_or(&at(&C.charger, "status"), "1")?;
                return Err(format!("VBUS didn't come up: {}", strerror(&e)));
            }
            Ok(())
        }
        Some("sink") => {
            if let Some(vbus) = &C.vbus {
                write_or(vbus, "disabled")?;
            }
            write_or(&at(&C.charger, "status"), "1")
        }
        _ => Err(format!("unknown power role {}", repr(role))),
    }
}

fn set_data_role(role: &Value) -> Result<(), String> {
    let Some(r @ ("host" | "device")) = role.as_str() else { return Err(format!("unknown data role {}", repr(role))) };
    let Some(path) = &C.role else { return Err("no USB role switch".into()) };
    write_or(path, r)
}

fn network() -> Value {
    let up = |i: &str| read(&host(&format!("/sys/class/net/{i}/carrier"))).as_deref() == Some("1");
    let mut links: Vec<String> = entries(&host("/sys/class/net")).iter().map(|p| p.rsplit('/').next().unwrap().to_string()).collect();
    links.sort();
    let eth = links.into_iter().find(|i| (i.starts_with("eth") || i.starts_with("en")) && up(i));
    let (link, iface) = match eth {
        Some(e) => (Some("ethernet"), Some(e)),
        None if up("usb0") => (Some("usb"), Some("usb0".to_string())),
        None => (None, None),
    };
    let speed = iface.and_then(|i| read(&host(&format!("/sys/class/net/{i}/speed"))));
    let speed = speed.filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())).and_then(|s| s.parse::<i64>().ok());
    json!({"link": link, "speed": speed, "address": C.node_ip, "api": API.reachable.load(Ordering::Relaxed)})
}

// --- the Kubernetes API, as this pod's service account --------------------------------------------------------

enum KErr {
    /// the API server answered with an error
    Http(u16, String),
    /// it didn't answer
    Net(String),
    /// its answer wasn't JSON
    Json(String),
}

impl std::fmt::Display for KErr {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            KErr::Http(code, reason) => write!(f, "HTTP Error {code}: {reason}"),
            KErr::Net(e) => write!(f, "<urlopen error {e}>"),
            KErr::Json(e) => write!(f, "{e}"),
        }
    }
}

struct Kube {
    base: String,
    agent: ureq::Agent,
    reachable: AtomicBool,
}

static API: LazyLock<Kube> = LazyLock::new(|| {
    let ca = fs::read(host(&format!("{SA}/ca.crt"))).expect("the service account's CA");
    let certs: Vec<_> = ureq::tls::parse_pem(&ca)
        .filter_map(|i| match i {
            Ok(ureq::tls::PemItem::Certificate(c)) => Some(c),
            _ => None,
        })
        .collect();
    let tls = ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::new_with_certs(&certs)).build();
    Kube {
        base: format!(
            "https://{}:{}",
            std::env::var("KUBERNETES_SERVICE_HOST").expect("KUBERNETES_SERVICE_HOST"),
            std::env::var("KUBERNETES_SERVICE_PORT").expect("KUBERNETES_SERVICE_PORT")
        ),
        agent: ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(5)))
            .http_status_as_error(false)
            .tls_config(tls)
            .build()
            .into(),
        reachable: AtomicBool::new(false),
    }
});

impl Kube {
    fn call(&self, method: &str, path: &str, body: Option<Value>, ctype: &str) -> Result<Value, KErr> {
        let req = ureq::http::Request::builder()
            .method(method)
            .uri(format!("{}{path}", self.base))
            .header("Authorization", format!("Bearer {}", read(&host(&format!("{SA}/token"))).unwrap_or_default()))
            .header("Content-Type", ctype)
            .header("Accept", "application/json");
        let res = match body {
            Some(b) => self.agent.run(req.body(b.to_string()).unwrap()),
            None => self.agent.run(req.body(()).unwrap()),
        };
        let mut r = match res {
            Ok(r) => r,
            Err(e) => {
                self.reachable.store(false, Ordering::Relaxed);
                return Err(KErr::Net(e.to_string()));
            }
        };
        self.reachable.store(true, Ordering::Relaxed);
        let status = r.status();
        if !status.is_success() {
            return Err(KErr::Http(status.as_u16(), status.canonical_reason().unwrap_or("").into()));
        }
        r.body_mut().read_json().map_err(|e| KErr::Json(e.to_string()))
    }

    fn node(&self) -> Result<Value, KErr> {
        self.call("GET", &format!("/api/v1/nodes/{}", C.node), None, "application/json")
    }

    fn cordon(&self, on: bool) -> Result<(), KErr> {
        self.call(
            "PATCH",
            &format!("/api/v1/nodes/{}", C.node),
            Some(json!({"spec": {"unschedulable": on}})),
            "application/strategic-merge-patch+json",
        )?;
        NODE_CACHE.lock().unwrap().0 = 0.0; // the next state shows it
        Ok(())
    }

    /// The pods a drain moves: not DaemonSets', not static, not finished; and how many the node has.
    fn movable(&self) -> Result<(Vec<Value>, usize), KErr> {
        let r = self.call("GET", &format!("/api/v1/pods?fieldSelector=spec.nodeName%3D{}", C.node), None, "application/json")?;
        let pods = r["items"].as_array().cloned().unwrap_or_default();
        let total = pods.len();
        let movable = pods
            .into_iter()
            .filter(|p| {
                !p["metadata"]["ownerReferences"].as_array().into_iter().flatten().any(|o| o["kind"] == "DaemonSet")
                    && p["metadata"]["annotations"].get("kubernetes.io/config.mirror").is_none()
                    && !matches!(p["status"]["phase"].as_str(), Some("Succeeded" | "Failed"))
            })
            .collect();
        Ok((movable, total))
    }

    fn evict(&self, p: &Value) -> Result<(), KErr> {
        let (ns, name) = (p["metadata"]["namespace"].as_str().unwrap_or(""), p["metadata"]["name"].as_str().unwrap_or(""));
        match self.call(
            "POST",
            &format!("/api/v1/namespaces/{ns}/pods/{name}/eviction"),
            Some(json!({"apiVersion": "policy/v1", "kind": "Eviction", "metadata": {"name": name, "namespace": ns}})),
            "application/json",
        ) {
            Err(KErr::Http(404 | 429, _)) => Ok(()), // gone already; a disruption budget: retried
            r => r.map(|_| ()),
        }
    }
}

fn by_namespace(pods: &[Value]) -> Map<String, Value> {
    let mut out = Map::new();
    for p in pods {
        let ns = p["metadata"]["namespace"].as_str().unwrap_or("").to_string();
        let n = out.get(&ns).and_then(Value::as_i64).unwrap_or(0);
        out.insert(ns, json!(n + 1));
    }
    out
}

// --- operations: drain, reboot, power off --------------------------------------------------------------------

struct Op {
    kind: String,
    step: String,
    pods_total: Option<i64>,
    pods_left: Option<i64>,
    by_namespace: Map<String, Value>,
    started: i64,
    error: Option<String>,
    cancel: bool,
    ended: Option<f64>,
}

static OP: Mutex<Option<Arc<Mutex<Op>>>> = Mutex::new(None);

fn start(kind: &str) -> Result<(), String> {
    let op = {
        let mut cur = OP.lock().unwrap();
        if let Some(o) = cur.as_ref() {
            let o = o.lock().unwrap();
            if o.step != "done" && o.step != "failed" {
                return Err(format!("a {} is running", o.kind));
            }
        }
        if (kind == "reboot" || kind == "poweroff") && C.talosconfig.is_empty() {
            return Err("no Talos API access for this node".into());
        }
        // the counts from the last look at the node, until the operation's own: the page shows them at once
        let pods = NODE_CACHE.lock().unwrap().1.as_ref().map(|s| s["pods"].clone()).unwrap_or(Value::Null);
        let op = Arc::new(Mutex::new(Op {
            kind: kind.into(),
            step: "draining".into(),
            pods_total: pods["movable"].as_i64(),
            pods_left: pods["movable"].as_i64(),
            by_namespace: pods["by_namespace"].as_object().cloned().unwrap_or_default(),
            started: now() as i64,
            error: None,
            cancel: false,
            ended: None,
        }));
        *cur = Some(op.clone());
        op
    };
    thread::spawn(move || run(op));
    Ok(())
}

/// Python's repr() of an argument list, for subprocess-style messages.
fn argv(args: &[&str]) -> String {
    format!("[{}]", args.iter().map(|a| format!("'{a}'")).collect::<Vec<_>>().join(", "))
}

/// Runs a command to its end or `timeout`, like subprocess.run(capture_output=True, timeout=…): its exit code
/// (None: killed by a signal), stdout and stderr.
fn command(args: &[&str], timeout: Duration) -> Result<(Option<i32>, String, String), String> {
    let mut child = Command::new(args[0])
        .args(&args[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| oserr(&e, args[0]))?;
    let drain = |mut r: Box<dyn Read + Send>| {
        thread::spawn(move || {
            let mut s = String::new();
            let _ = r.read_to_string(&mut s);
            s
        })
    };
    let (out, err) = (drain(Box::new(child.stdout.take().unwrap())), drain(Box::new(child.stderr.take().unwrap())));
    let deadline = std::time::Instant::now() + timeout;
    let status = loop {
        if let Some(s) = child.try_wait().map_err(|e| e.to_string())? {
            break s;
        }
        if std::time::Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("Command '{}' timed out after {} seconds", argv(args), timeout.as_secs()));
        }
        thread::sleep(Duration::from_millis(50));
    };
    Ok((status.code(), out.join().unwrap_or_default(), err.join().unwrap_or_default()))
}

fn run(op: Arc<Mutex<Op>>) {
    let kind = op.lock().unwrap().kind.clone();
    let result = (|| -> Result<(), String> {
        if kind == "drain" {
            API.cordon(true).map_err(|e| e.to_string())?;
        } else {
            // Talos cordons (marking it its own, to uncordon after boot) and drains, then shuts down
            let verb = if kind == "reboot" { "reboot" } else { "shutdown" };
            let args = ["talosctl", "--talosconfig", &C.talosconfig, "-n", &C.node_ip, verb, "--wait=false"];
            let (code, _, stderr) = command(&args, Duration::from_secs(60))?;
            if code != Some(0) {
                let e = match code {
                    Some(c) => format!("Command '{}' returned non-zero exit status {c}.", argv(&args)),
                    None => format!("Command '{}' died with a signal.", argv(&args)),
                };
                let text = if stderr.is_empty() { e.clone() } else { stderr };
                return Err(text.trim().lines().last().map_or(e, str::to_string));
            }
        }
        let deadline = now() + 600.0;
        while !op.lock().unwrap().cancel && now() < deadline {
            let pods = match API.movable() {
                Ok((pods, _)) => pods,
                Err(KErr::Json(e)) => return Err(e),
                Err(e) if kind == "drain" => return Err(e.to_string()),
                Err(_) => break, // Talos is stopping this node: its pods, the API's reachability with them
            };
            {
                let mut o = op.lock().unwrap();
                let left = pods.len() as i64;
                o.pods_left = Some(left);
                o.by_namespace = by_namespace(&pods);
                if o.pods_total.is_none_or(|t| t < left) {
                    o.pods_total = Some(left);
                }
            }
            if pods.is_empty() {
                break;
            }
            if kind == "drain" {
                for p in &pods {
                    API.evict(p).map_err(|e| e.to_string())?;
                }
            }
            thread::sleep(Duration::from_secs(3));
        }
        let (cancel, left) = {
            let o = op.lock().unwrap();
            (o.cancel, o.pods_left)
        };
        if cancel {
            API.cordon(false).map_err(|e| e.to_string())?;
            op.lock().unwrap().step = "done".into();
        } else if let Some(n @ 1..) = left
            && kind == "drain"
        {
            return Err(format!("{n} pods still here after 10 min"));
        } else {
            op.lock().unwrap().step = if kind == "drain" { "done" } else { "shutting-down" }.into();
        }
        Ok(())
    })();
    let mut o = op.lock().unwrap();
    if let Err(e) = result {
        o.step = "failed".into();
        o.error = Some(e);
    }
    o.ended = Some(now());
}

/// The running operation; a finished one for 2 min more (the page shows how it ended), then none.
fn operation() -> Value {
    let mut cur = OP.lock().unwrap();
    let expired = cur.as_ref().is_some_and(|o| {
        let o = o.lock().unwrap();
        (o.step == "done" || o.step == "failed") && now() - o.ended.unwrap_or_else(now) > 120.0
    });
    if expired {
        *cur = None;
    }
    cur.as_ref().map_or(Value::Null, |o| {
        let o = o.lock().unwrap();
        json!({"kind": o.kind, "step": o.step, "pods_total": o.pods_total, "pods_left": o.pods_left,
               "by_namespace": o.by_namespace, "started": o.started, "error": o.error})
    })
}

fn cancel() -> Result<(), String> {
    let cur = OP.lock().unwrap();
    match cur.as_ref() {
        Some(o) => {
            let mut o = o.lock().unwrap();
            if o.kind != "drain" || o.step != "draining" {
                return Err("no drain to cancel".into());
            }
            o.cancel = true;
            Ok(())
        }
        None => Err("no drain to cancel".into()),
    }
}

/// (when, state) of the last look at the node
static NODE_CACHE: Mutex<(f64, Option<Value>)> = Mutex::new((0.0, None));

/// The node and its pods, at most every 3 s: the page polls every second.
fn node_state() -> Value {
    {
        let c = NODE_CACHE.lock().unwrap();
        if let (at, Some(s)) = &*c
            && now() - at < 3.0
        {
            return s.clone();
        }
    }
    let at = now();
    let s = fetch_node();
    *NODE_CACHE.lock().unwrap() = (at, Some(s.clone()));
    s
}

fn fetch_node() -> Value {
    let (n, (pods, total)) = match API.node().and_then(|n| Ok((n, API.movable()?))) {
        Ok(r) => r,
        Err(_) => {
            return json!({"name": C.node, "cluster": C.cluster, "ready": null, "cordoned": null, "talos_version": null,
                          "pods": null});
        }
    };
    let ready = n["status"]["conditions"].as_array().into_iter().flatten().find(|c| c["type"] == "Ready").is_some_and(|c| c["status"] == "True");
    let os_image = n["status"]["nodeInfo"]["osImage"].as_str().unwrap_or("");
    let talos = os_image.contains('(').then(|| os_image.rsplit('(').next().unwrap().trim_end_matches(')').to_string());
    json!({"name": C.node, "cluster": C.cluster, "ready": ready, "cordoned": n["spec"]["unschedulable"].as_bool().unwrap_or(false),
           "talos_version": talos, "pods": {"total": total, "movable": pods.len(), "by_namespace": by_namespace(&pods)}})
}

// --- the window, through sway's IPC ---------------------------------------------------------------------------

static SHOWN: AtomicI64 = AtomicI64::new(0);

fn sway(cmd: &[&str]) -> Result<String, String> {
    let sock = entries(&C.run)
        .into_iter()
        .filter(|p| {
            let n = p.rsplit('/').next().unwrap();
            n.starts_with("sway-ipc.") && n.ends_with(".sock")
        })
        .filter_map(|p| Some((fs::metadata(&p).ok()?.modified().ok()?, p)))
        .max();
    let Some((_, sock)) = sock else { return Ok(String::new()) };
    let mut args = vec!["swaymsg", "-s", &sock];
    args.extend(cmd);
    command(&args, Duration::from_secs(5)).map(|(_, out, _)| out)
}

fn visible() -> Result<bool, String> {
    fn walk(n: &Value, app_id: &str) -> bool {
        (n["app_id"] == app_id && n["visible"] == true)
            || n["nodes"].as_array().into_iter().chain(n["floating_nodes"].as_array()).flatten().any(|c| walk(c, app_id))
    }
    let tree = sway(&["-t", "get_tree"])?;
    let tree = if tree.is_empty() { "{}" } else { &tree };
    Ok(serde_json::from_str(tree).is_ok_and(|t| walk(&t, APP_ID.get().unwrap())))
}

fn show(on: bool) -> Result<(), String> {
    let w = format!("[app_id=\"{}\"]", APP_ID.get().unwrap());
    if on {
        SHOWN.fetch_add(1, Ordering::Relaxed);
        sway(&[&format!("{w} scratchpad show, resize set width 100 ppt height 100 ppt, move position 0 0, focus")])?;
    } else {
        sway(&[&format!("{w} move scratchpad")])?;
    }
    Ok(())
}

// --- the API -------------------------------------------------------------------------------------------------

pub fn state() -> Value {
    json!({"shown": SHOWN.load(Ordering::Relaxed), "node": node_state(), "network": network(), "battery": battery(),
           "usb": {"data_role": C.role.as_ref().map(|r| read(r).unwrap_or_default()),
                   "power_role": if sourcing() { "source" } else { "sink" }, "charger": charger_present()},
           "actions": {"reboot": !C.talosconfig.is_empty(), "poweroff": !C.talosconfig.is_empty()},
           "operation": operation()})
}

/// One of the API's POSTs: None for an unknown path, else its outcome (an error is a 409 with its message).
pub fn post(path: &str, b: &Value) -> Option<Result<(), String>> {
    Some(match path {
        "/api/toggle" => visible().and_then(|v| show(!v)),
        "/api/close" => show(false),
        "/api/drain" => start("drain"),
        "/api/reboot" => start("reboot"),
        "/api/poweroff" => start("poweroff"),
        "/api/uncordon" => API.cordon(false).map_err(|e| e.to_string()),
        "/api/data-role" => set_data_role(&b["role"]),
        "/api/power-role" => set_power_role(&b["role"]),
        "/api/cancel" => cancel(),
        _ => return None,
    })
}

fn handle(stream: TcpStream) -> io::Result<()> {
    let mut r = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    r.read_line(&mut line)?;
    let mut words = line.split_whitespace();
    let (method, path) = (words.next().unwrap_or(""), words.next().unwrap_or("").to_string());
    let mut length = 0;
    loop {
        let mut h = String::new();
        if r.read_line(&mut h)? == 0 || h.trim().is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':')
            && k.eq_ignore_ascii_case("content-length")
        {
            length = v.trim().parse().unwrap_or(0);
        }
    }
    let (code, ctype, body) = match method {
        "GET" if path == "/api/state" => (200, "application/json", state().to_string()),
        "GET" => (404, "text/plain", "not found".into()),
        "POST" => {
            let mut raw = vec![0; length];
            r.read_exact(&mut raw)?;
            let b = if length == 0 || raw.is_empty() { Ok(json!({})) } else { serde_json::from_slice(&raw).map_err(|e| e.to_string()) };
            match b.map(|b| post(&path, &b)) {
                Ok(None) => (404, "text/plain", "not found".into()),
                Ok(Some(Ok(()))) => (200, "application/json", r#"{"ok": true}"#.into()),
                Ok(Some(Err(e))) | Err(e) => (409, "application/json", json!({"error": e}).to_string()),
            }
        }
        _ => (501, "text/plain", "unsupported method".into()),
    };
    let reason = match code {
        200 => "OK",
        404 => "Not Found",
        409 => "Conflict",
        _ => "Not Implemented",
    };
    let mut s = stream;
    write!(
        s,
        "HTTP/1.0 {code} {reason}\r\nContent-Type: {ctype}\r\nCache-Control: no-store\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
}

/// Back to sink at the battery floor: the adapter loses power and the network drops, but the phone lives.
fn watch_floor() {
    loop {
        thread::sleep(Duration::from_secs(15));
        if sourcing() && num(&at(&C.battery, "capacity"), 100) <= C.floor {
            let _ = set_power_role(&json!("sink"));
        }
    }
}

/// Serves the API on `addr` (host:port) for the window with `app_id`, and watches the battery floor.
pub fn serve(addr: &str, app_id: &str) {
    let _ = APP_ID.set(app_id.to_string());
    #[allow(deprecated)] // ring has no post-quantum key exchange; the API server is on the node's network
    let _ = rustls::crypto::ring::default_provider().install_default();
    // at the start: no NODE_NAME, service account or API server address, no menu
    LazyLock::force(&C);
    LazyLock::force(&API);
    let listener = TcpListener::bind(addr).unwrap_or_else(|e| panic!("{addr}: {e}"));
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            thread::spawn(move || handle(stream));
        }
    });
    thread::spawn(watch_floor);
}
