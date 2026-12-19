//! The power menu: menu.py's /api/state every second, its actions as POSTs. menu.py shows and hides the window
//! (sway's scratchpad); this draws what the state says and closes itself after 30 s untouched.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use slint::{ComponentHandle, Timer, TimerMode};

use crate::{Action, Drain, Menu, MenuWindow, Notice, Role, Stat, Step, agent, get_json, hhmm, model, s, sync};

const IDLE: Duration = Duration::from_secs(30);
const FLASH: Duration = Duration::from_secs(4);
// a finished hold waits this long for its operation to show up
const START: Duration = Duration::from_secs(10);

fn hold_ms(kind: &str) -> u64 {
    if kind == "source" { 3000 } else { 2000 }
}

const X_EJECT: &str = "\u{f052}";
const X_PLAY: &str = "\u{f04b}";
const X_REBOOT: &str = "\u{f01e}";
const X_POWER: &str = "\u{f011}";
const X_BOLT: &str = "\u{f0e7}";
const X_SWAP: &str = "\u{f362}";

#[derive(Default)]
struct Op {
    tot: BTreeMap<String, i64>, // movable pods by namespace, the most seen: the drain rows' totals
    drained: Option<i64>,       // seconds the drain took
}

struct St {
    ui: slint::Weak<MenuWindow>,
    base: String,
    wake: mpsc::Sender<()>,
    s: Value, // the last /api/state
    view: String, // main | source | poweroff | reboot | host | device
    shown_seen: Option<i64>,
    armed: bool,
    touched: Instant,
    flash: String,
    flash_until: Instant,
    hold: Option<(String, Instant)>,
    hold_timer: Timer,
    busy: Option<(String, Instant)>,
    last_ns: BTreeMap<String, i64>,
    ops: HashMap<i64, Op>,
    _tick: Timer,
}

thread_local! {
    static ST: RefCell<Option<St>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut St) -> R) -> Option<R> {
    ST.with(|st| st.borrow_mut().as_mut().map(f))
}

pub fn page(title: &str, origin: &str) -> MenuWindow {
    let ui = MenuWindow::new().unwrap();
    ui.set_page_title(title.into());
    let g = ui.global::<Menu>();
    g.set_notices(model());
    g.set_stats(model());
    g.set_roles(model());
    g.set_actions(model());
    g.set_steps(model());
    g.set_drains(model());
    g.on_act(|name, arg| {
        with(|st| act(st, &name, &arg));
    });
    g.on_hold_start(|kind| {
        with(|st| {
            st.touched = Instant::now();
            if st.hold.is_some() || st.busy.is_some() {
                return;
            }
            st.hold = Some((kind.to_string(), Instant::now()));
            st.hold_timer.start(TimerMode::Repeated, Duration::from_millis(16), || {
                with(fill);
            });
        });
    });
    g.on_hold_stop(|| {
        with(|st| {
            st.touched = Instant::now();
            drop_hold(st);
        });
    });
    g.on_touched(|| {
        with(|st| st.touched = Instant::now());
    });

    let (wake, woken) = mpsc::channel();
    let (weak, url) = (ui.as_weak(), format!("{origin}/api/state"));
    thread::spawn(move || {
        let agent = agent();
        loop {
            // an unanswered poll keeps the last state
            if let Some(v) = get_json(&agent, &url) {
                let _ = weak.upgrade_in_event_loop(move |_| {
                    with(|st| state(st, v));
                });
            }
            let _ = woken.recv_timeout(Duration::from_secs(1));
        }
    });
    // idle close, flash expiry, the start window of reboot and power off
    let tick = Timer::default();
    tick.start(TimerMode::Repeated, Duration::from_millis(250), || {
        with(|st| {
            if st.s.is_null() {
                return;
            }
            let now = Instant::now();
            if running(&st.s) || st.hold.is_some() {
                st.touched = now; // progress never closes; the 30 s start when it ends
            }
            if st.busy.as_ref().is_some_and(|b| now > b.1) {
                st.busy = None;
                st.view = "main".into();
            }
            if st.armed && now - st.touched >= IDLE {
                st.view = "main".into();
                st.armed = false;
                post(st, "/api/close", json!({}), None);
            }
            render(st);
        });
    });
    ST.with(|st| {
        *st.borrow_mut() = Some(St {
            ui: ui.as_weak(),
            base: origin.to_string(),
            wake,
            s: Value::Null,
            view: "main".into(),
            shown_seen: None,
            armed: false,
            touched: Instant::now(),
            flash: String::new(),
            flash_until: Instant::now(),
            hold: None,
            hold_timer: Timer::default(),
            busy: None,
            last_ns: BTreeMap::new(),
            ops: HashMap::new(),
            _tick: tick,
        })
    });
    ui
}

// ---------- state ----------

fn ns_counts(v: &Value) -> BTreeMap<String, i64> {
    v.as_object().into_iter().flatten().map(|(k, c)| (k.clone(), c.as_i64().unwrap_or(0))).collect()
}

fn state(st: &mut St, s: Value) {
    let shown = s["shown"].as_i64().unwrap_or(0);
    if st.shown_seen != Some(shown) {
        // shown again: start over from the main view
        if st.shown_seen.is_some() || shown > 0 {
            st.armed = true;
            st.touched = Instant::now();
        }
        st.shown_seen = Some(shown);
        st.view = "main".into();
        st.busy = None;
        drop_hold(st);
    }
    let o = &s["operation"];
    if o.is_null() {
        if s["node"]["pods"].is_object() {
            st.last_ns = ns_counts(&s["node"]["pods"]["by_namespace"]);
        }
    } else {
        let started = o["started"].as_i64().unwrap_or(0);
        let m = st.ops.entry(started).or_insert_with(|| Op { tot: st.last_ns.clone(), drained: None });
        for (ns, c) in ns_counts(&o["by_namespace"]) {
            let t = m.tot.entry(ns).or_default();
            *t = (*t).max(c);
        }
        if self::s(&o["step"]) == "shutting-down" && m.drained.is_none() {
            m.drained = Some((jiff::Timestamp::now().as_second() - started).max(0));
        }
        if st.busy.is_some() {
            st.busy = None;
            st.view = "main".into();
        }
    }
    st.s = s;
    render(st);
}

fn running(s: &Value) -> bool {
    let o = &s["operation"];
    match self::s(&o["step"]) {
        "draining" | "shutting-down" => true,
        "done" => self::s(&o["kind"]) != "drain",
        _ => false,
    }
}

// ---------- actions ----------

/// What to do once a POST answered.
enum Then {
    Held(String),
}

fn post(st: &St, path: &str, body: Value, then: Option<Then>) {
    let (url, weak) = (format!("{}{path}", st.base), st.ui.clone());
    thread::spawn(move || {
        let error = match agent().post(&url).send_json(&body) {
            Ok(r) if r.status().is_success() => None,
            Ok(mut r) => Some(
                r.body_mut()
                    .read_json::<Value>()
                    .ok()
                    .and_then(|v| v["error"].as_str().map(str::to_string))
                    .unwrap_or_else(|| r.status().to_string()),
            ),
            Err(_) => Some("The menu service does not answer".to_string()),
        };
        let _ = weak.upgrade_in_event_loop(move |_| {
            with(|st| posted(st, error, then));
        });
    });
}

fn posted(st: &mut St, error: Option<String>, then: Option<Then>) {
    match error {
        None => {
            let _ = st.wake.send(()); // the new state at once
            // reboot and power off: stay on the full bar until the operation shows up
            if let Some(Then::Held(kind)) = then
                && kind != "poweroff"
                && kind != "reboot"
            {
                st.busy = None;
                st.view = "main".into();
            }
        }
        Some(e) => {
            st.flash = e;
            st.flash_until = Instant::now() + FLASH;
            if then.is_some() {
                st.busy = None;
            }
        }
    }
    render(st);
}

fn act(st: &mut St, name: &str, arg: &str) {
    st.touched = Instant::now();
    match name {
        "close" => {
            st.view = "main".into();
            st.busy = None;
            st.armed = false;
            post(st, "/api/close", json!({}), None);
        }
        "cancel" => st.view = "main".into(),
        "confirm" => st.view = arg.into(),
        "drain" => post(st, "/api/drain", json!({}), None),
        "uncordon" => post(st, "/api/uncordon", json!({}), None),
        "stop" => post(st, "/api/cancel", json!({}), None),
        "sink" => post(st, "/api/power-role", json!({"role": "sink"}), None),
        _ => {}
    }
    render(st);
}

fn held(st: &mut St, kind: String) {
    st.busy = Some((kind.clone(), Instant::now() + START));
    let (path, body) = match kind.as_str() {
        "source" => ("/api/power-role".to_string(), json!({"role": "source"})),
        "host" | "device" => ("/api/data-role".to_string(), json!({"role": kind})),
        k => (format!("/api/{k}"), json!({})),
    };
    post(st, &path, body, Some(Then::Held(kind)));
    render(st);
}

fn fill(st: &mut St) {
    let Some((kind, t0)) = st.hold.clone() else { return };
    let p = (t0.elapsed().as_millis() as f32 / hold_ms(&kind) as f32).min(1.0);
    if let Some(ui) = st.ui.upgrade() {
        ui.global::<Menu>().set_hold_progress(p);
    }
    if p >= 1.0 {
        drop_hold(st);
        held(st, kind);
    }
}

fn drop_hold(st: &mut St) {
    if st.hold.take().is_some() {
        st.hold_timer.stop();
        if let Some(ui) = st.ui.upgrade() {
            ui.global::<Menu>().set_hold_progress(0.0);
        }
        render(st);
    }
}

// ---------- views ----------

fn plural(n: impl std::fmt::Display, w: &str) -> String {
    let n = n.to_string();
    format!("{n} {w}{}", if n == "1" { "" } else { "s" })
}

fn cap(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or("—".into(), |f| f.to_uppercase().chain(c).collect())
}

fn dur(m: i64) -> String {
    let (h, r) = (m / 60, m % 60);
    match (h, r) {
        (0, r) => format!("{r} min"),
        (h, 0) => format!("{h} h"),
        (h, r) => format!("{h} h {r} min"),
    }
}

fn speed(s: &Value) -> Option<String> {
    let s = s.as_i64()?;
    Some(if s >= 1000 { format!("{} Gb/s", (s as f64 / 100.0).round() / 10.0) } else { format!("{s} Mb/s") })
}

/// a number, or – when unknown
fn num(v: &Value) -> String {
    v.as_i64().map_or("–".into(), |n| n.to_string())
}

fn notice(tone: i32, title: impl Into<String>, text: impl Into<String>) -> Notice {
    Notice { tone, title: title.into().into(), text: text.into().into() }
}

fn stat(tone: i32, k: &str, v: impl Into<String>, d: impl Into<String>) -> Stat {
    Stat { k: k.into(), v: v.into().into(), d: d.into().into(), tone }
}

fn step(state: i32, i: usize, title: impl Into<String>, text: impl Into<String>) -> Step {
    Step { state, n: i.to_string().into(), title: title.into().into(), text: text.into().into() }
}

fn action(icon: &str, title: &str, hint: impl Into<String>, act: &str, arg: &str, off: bool, danger: bool) -> Action {
    Action { icon: icon.into(), title: title.into(), hint: hint.into().into(), act: act.into(), arg: arg.into(), off, danger }
}

fn render(st: &mut St) {
    if st.s.is_null() || st.hold.is_some() {
        return; // never change the view under a finger: the hold's end renders
    }
    if !st.flash.is_empty() && Instant::now() > st.flash_until {
        st.flash.clear();
    }
    let Some(ui) = st.ui.upgrade() else { return };
    let g = ui.global::<Menu>();
    let s = &st.s;
    let (o, n, net, b) = (&s["operation"], &s["node"], &s["network"], &s["battery"]);
    let name = self::s(&n["name"]);

    // the header
    let pods = if n["pods"].is_object() { format!(" · {}", plural(num(&n["pods"]["total"]), "pod")) } else { String::new() };
    let (head, sub) = if running(s) {
        match (self::s(&o["step"]), self::s(&o["kind"])) {
            ("draining", _) => (1, "Cordoned · draining".to_string()),
            (_, "reboot") => (1, "Drained · rebooting".into()),
            _ => (1, "Drained · powering off".into()),
        }
    } else if net["api"] != true {
        let link = if net["link"].is_string() { "Cluster unreachable" } else { "No link" };
        let batt = if self::s(&b["state"]) == "on battery" { " · on battery" } else { "" };
        (2, format!("{link}{batt}"))
    } else if n["ready"] == false {
        (2, format!("Not ready{pods}"))
    } else if n["cordoned"] == true {
        (1, format!("Cordoned{pods}"))
    } else {
        (0, format!("Ready{pods}"))
    };
    g.set_name(name.to_uppercase().into());
    g.set_head_state(head);
    g.set_head_sub(sub.into());
    g.set_closable(!running(s));
    g.set_flash(st.flash.clone().into());

    if running(s) {
        if self::s(&o["step"]) == "draining" { progress(st, &g) } else { going_down(st, &g) }
    } else if st.view == "main" {
        main_view(st, &g)
    } else {
        confirm(st, &g)
    }
}

fn main_view(st: &St, g: &Menu) {
    let s = &st.s;
    let (n, net, b, u, a, o) = (&s["node"], &s["network"], &s["battery"], &s["usb"], &s["actions"], &s["operation"]);
    let source = self::s(&u["power_role"]) == "source";
    let floor = num(&b["floor"]);
    let to_floor = b["minutes_to_floor"].as_i64().map_or(String::new(), |m| format!(" About {} to {floor}%.", dur(m)));
    let mut notes = vec![];
    if !st.flash.is_empty() {
        notes.push(notice(2, st.flash.clone(), ""));
    }
    if self::s(&o["step"]) == "failed" {
        let kind = match self::s(&o["kind"]) {
            "drain" => "Drain",
            "reboot" => "Reboot",
            _ => "Power off",
        };
        notes.push(notice(2, format!("{kind} failed"), self::s(&o["error"])));
    }
    if source {
        notes.push(notice(1, "Switch to Sink before plugging the charger back in", format!("One tap on Sink below, no hold.{to_floor}")));
    }
    sync(g.get_notices(), notes);

    // network, battery, USB-C
    let link = match self::s(&net["link"]) {
        "ethernet" => Some("Ethernet"),
        "usb" => Some("USB"),
        _ => None,
    };
    let api = net["api"] == true;
    let net_v = match link {
        Some(l) => [Some(l.to_string()), speed(&net["speed"]), (!api).then(|| "no API".into())].into_iter().flatten().collect::<Vec<_>>().join(" · "),
        None => "No link".into(),
    };
    let bstate = self::s(&b["state"]);
    let batt_v = format!(
        "{}% · {}",
        num(&b["percent"]),
        match bstate {
            "held" => "held at storage level",
            s => s,
        }
    );
    let batt_d = match (bstate, b["minutes_to_floor"].as_i64(), b["voltage"].as_f64()) {
        ("on battery", Some(m), _) => format!("{} to {floor}%", dur(m)),
        (_, _, Some(v)) => format!("{v:.2} V"),
        _ => String::new(),
    };
    let usb_v = format!("{} · {}{}", cap(self::s(&u["data_role"])), cap(self::s(&u["power_role"])), if source { " · running the adapter" } else { "" });
    let usb_d = if source { "5 V out" } else if u["charger"] == true { "charger in" } else { "no charger" };
    sync(
        g.get_stats(),
        vec![
            stat(if link.is_none() { 2 } else if api { 0 } else { 1 }, "NETWORK", net_v, match self::s(&net["address"]) {
                "" => "no address",
                a => a,
            }),
            stat(if bstate == "on battery" { 1 } else { 0 }, "BATTERY", batt_v, batt_d),
            stat(0, "USB-C", usb_v, usb_d),
        ],
    );

    // the node
    let movable = &n["pods"]["movable"];
    if !api {
        g.set_node_note("Unknown".into());
        g.set_node_action(action(X_EJECT, "Drain node", "Cluster unreachable: node state unknown", "drain", "", true, false));
    } else if n["cordoned"] == true {
        g.set_node_note("Reversible".into());
        g.set_node_action(action(X_PLAY, "Uncordon", "Let pods run here again", "uncordon", "", false, false));
    } else {
        let what = if movable.is_i64() { plural(num(movable), "pod") } else { "its pods".into() };
        g.set_node_note("Reversible".into());
        g.set_node_action(action(X_EJECT, "Drain node", format!("Cordon, move {what}. 10–60 s"), "drain", "", false, false));
    }

    // the USB-C port
    let device = self::s(&u["data_role"]) == "device";
    let data = Role {
        label: "DATA ROLE".into(),
        a: "Host".into(),
        ah: "Ethernet adapter".into(),
        b: "Device".into(),
        bh: "Router or PC".into(),
        second: device,
        caution: true,
        note: "Switching cuts the network".into(),
        act_a: if device { "confirm" } else { "" }.into(),
        arg_a: "host".into(),
        act_b: if device { "" } else { "confirm" }.into(),
        arg_b: "device".into(),
        ..Default::default()
    };
    let power = Role {
        label: "POWER ROLE".into(),
        a: "Sink".into(),
        ah: "Charges from the adapter".into(),
        b: "Source".into(),
        bh: "Powers the adapter".into(),
        ..Default::default()
    };
    let power = if source {
        Role { second: true, note: format!("At {floor}% it switches to Sink by itself and the network drops").into(), act_a: "sink".into(), ..power }
    } else if u["charger"] == true {
        Role { blocked: true, note: "Unplug the charger from the adapter first".into(), ..power }
    } else {
        Role { note: "Source runs the adapter from the battery".into(), act_b: "confirm".into(), arg_b: "source".into(), ..power }
    };
    sync(g.get_roles(), vec![data, power]);
    g.set_port_note(if source { "Back to Sink: one tap" } else { "Hold to confirm" }.into());

    // power
    let (reboot, poweroff) = (a["reboot"] == true, a["poweroff"] == true);
    let drained = n["cordoned"] == true && api && movable.as_i64() == Some(0);
    g.set_power_note(
        if !reboot && !poweroff {
            "No Talos API access"
        } else if drained {
            "Already drained · hold to confirm"
        } else {
            "Drains first · hold to confirm"
        }
        .into(),
    );
    let no = "No Talos API access";
    sync(
        g.get_actions(),
        vec![
            action(X_REBOOT, "Reboot", if reboot { "Back in 2 min, then uncordon" } else { no }, "confirm", "reboot", !reboot, true),
            action(X_POWER, "Power off", if poweroff { "Dark screen: unplug the charger" } else { no }, "confirm", "poweroff", !poweroff, true),
        ],
    );
    g.set_view(0);
}

fn confirm(st: &St, g: &Menu) {
    let s = &st.s;
    let (n, net, b) = (&s["node"], &s["network"], &s["battery"]);
    let name = self::s(&n["name"]);
    let view = st.view.as_str();
    let floor = num(&b["floor"]);
    let moving = format!(
        "{} to other nodes. This menu stays up.",
        if n["pods"].is_object() { format!("{} move", plural(num(&n["pods"]["movable"]), "pod")) } else { "Its pods move".into() }
    );
    let speed = speed(&net["speed"]).map_or(String::new(), |s| format!(" · {s}"));
    let link = self::s(&net["link"]);
    let link_now = match link {
        "ethernet" => format!("eth0{speed}"),
        "usb" => format!("usb0{speed}"),
        _ => "no link".into(),
    };
    let address = match self::s(&net["address"]) {
        "" => String::new(),
        a => format!(", {a}"),
    };
    // icon, tone (1 amber, 2 red), kick, title, note, lead, comparison, notice, steps, hold (tone, label), foot
    let (icon, tone, kick, title, note, lead, cmp, warn, steps, hold, foot): (_, _, _, String, _, String, Vec<Stat>, Vec<Notice>, Vec<(String, String)>, (i32, String), _) = match view {
        "source" => (
            X_BOLT,
            2,
            "USB-C POWER ROLE",
            "Switch to Source?".into(),
            "",
            "The phone powers the USB-C Ethernet adapter from its own battery. The link comes up in about 3 s.".into(),
            vec![
                stat(
                    0,
                    "NOW · SINK",
                    match link {
                        "usb" => "Router or PC",
                        "" => "Adapter unpowered",
                        _ => "Ethernet adapter",
                    },
                    format!("no charger · {link_now}"),
                ),
                stat(0, "AFTER · SOURCE", "Powers the adapter", "5 V out on VBUS"),
            ],
            vec![notice(
                2,
                "Never two power sources on one adapter",
                "The phone sees no charger now. Keep it that way while sourcing: no charger and no powered hub on the adapter. Two sources fight on VBUS and can damage the phone, the adapter and the charger.",
            )],
            vec![
                (
                    match b["minutes_to_floor"].as_i64() {
                        Some(m) => format!("Runs from the battery: about {} to {floor}%", dur(m)),
                        None => format!("Runs from the battery down to {floor}%"),
                    },
                    format!("Estimate from {}% at the measured draw.", num(&b["percent"])),
                ),
                (format!("At {floor}% it switches back to Sink by itself"), "The adapter loses power and the network drops.".into()),
                ("Before the charger goes back in".into(), "Switch to Sink in this menu first: one tap, no hold.".into()),
            ],
            (2, "Charger unplugged · hold to source".into()),
            "Check the adapter: no charger, no powered hub. Let go early to stop.",
        ),
        "poweroff" => (
            X_POWER,
            2,
            "POWER OFF",
            format!("Power off {name}?"),
            "About 1 min",
            "When the screen goes dark, unplug the charger: with one connected the phone starts again by itself. To start it again, hold the power button or plug the charger in.".into(),
            vec![],
            vec![],
            vec![
                ("Cordon and drain".into(), moving),
                ("Power off".into(), "Talos shuts down, about 10 s".into()),
                ("The screen goes dark".into(), "Unplug the charger now, or it starts again".into()),
            ],
            (2, "Hold to power off".into()),
            "Nothing starts until the bar is full. Let go early to stop.",
        ),
        "reboot" => (
            X_REBOOT,
            2,
            "REBOOT",
            format!("Reboot {name}?"),
            "About 3 min",
            format!("{name} drains, restarts and is back in about 2 min. It stays cordoned until you uncordon it from this menu."),
            vec![],
            vec![],
            vec![
                ("Cordon and drain".into(), moving),
                ("Reboot".into(), "Talos restarts, back in about 2 min".into()),
                ("Uncordon".into(), "From this menu, once it is back".into()),
            ],
            (2, "Hold to reboot".into()),
            "Nothing starts until the bar is full. Let go early to stop.",
        ),
        _ => {
            // host or device
            let dev = view == "device";
            let pods = if n["pods"].is_object() {
                format!("Its {} keep running", plural(num(&n["pods"]["total"]), "pod"))
            } else {
                "Its pods keep running".into()
            };
            let until = if dev { "a router or PC answers on usb0" } else { "the Ethernet adapter links up on eth0" };
            (
                X_SWAP,
                1,
                "USB-C DATA ROLE",
                format!("Switch to {view} mode?"),
                "",
                String::new(),
                if dev {
                    vec![stat(0, "NOW · HOST", "Ethernet adapter", link_now), stat(0, "AFTER · DEVICE", "Router or PC", "usb0 · it drives it")]
                } else {
                    vec![stat(0, "NOW · DEVICE", "Router or PC", link_now), stat(0, "AFTER · HOST", "Ethernet adapter", "eth0 · the phone drives it")]
                },
                vec![notice(
                    1,
                    "This cuts the network link",
                    format!("{name} drops off {}, and shows Not ready there, until {until}. {pods}: nothing is drained.", self::s(&n["cluster"])),
                )],
                if dev {
                    vec![
                        ("The port switches to device mode".into(), "The Ethernet link goes down at once".into()),
                        ("Swap the cable".into(), "Unplug the adapter, plug in the router or PC".into()),
                        ("The link comes up on usb0".into(), format!("Same address{address}")),
                    ]
                } else {
                    vec![
                        ("The port switches to host mode".into(), "The USB link goes down at once".into()),
                        ("Swap the cable".into(), "Unplug the router or PC, plug in the adapter".into()),
                        ("The link comes up on eth0".into(), format!("Same address{address}")),
                    ]
                },
                (1, format!("Hold to switch to {view}")),
                "Wrong cable? Switch back here: this menu works without the network.",
            )
        }
    };
    g.set_kick_icon(icon.into());
    g.set_kick_tone(tone);
    g.set_kick(kick.into());
    g.set_headline(title.into());
    g.set_lead(lead.into());
    sync(g.get_stats(), cmp);
    sync(g.get_notices(), warn);
    g.set_steps_note(note.into());
    sync(g.get_steps(), steps.into_iter().enumerate().map(|(i, (t, x))| step(0, i + 1, t, x)).collect());
    g.set_hold_tone(hold.0);
    g.set_hold_label(hold.1.into());
    g.set_hold_secs(format!("{} s", hold_ms(view) / 1000).into());
    g.set_hold_kind(view.into());
    g.set_hold_full(st.busy.as_ref().is_some_and(|b| b.0 == view));
    g.set_foot(foot.into());
    g.set_view(1);
}

fn progress(st: &St, g: &Menu) {
    let s = &st.s;
    let (o, n) = (&s["operation"], &s["node"]);
    let name = self::s(&n["name"]);
    let kind = self::s(&o["kind"]);
    let (icon, tone, title, later): (_, _, _, &[(&str, &str)]) = match kind {
        "drain" => (X_EJECT, 0, "DRAIN NODE", &[("Stays cordoned", "Uncordon from this menu to take pods again")]),
        "poweroff" => (
            X_POWER,
            2,
            "POWER OFF",
            &[("Power off", "Starts by itself when the last pod has moved"), ("The screen goes dark", "Unplug the charger now, or it starts again")],
        ),
        _ => (X_REBOOT, 2, "REBOOT", &[("Reboot", "Starts by itself when the last pod has moved"), ("Back in about 2 min", "It uncordons itself")]),
    };
    let started = o["started"].as_i64().unwrap_or(0);
    let empty = Op::default();
    let m = st.ops.get(&started).unwrap_or(&empty);
    let (total, left) = (o["pods_total"].as_i64(), o["pods_left"].as_i64());
    let elapsed = (jiff::Timestamp::now().as_second() - started).max(0);
    g.set_kick_icon(icon.into());
    g.set_kick_tone(tone);
    g.set_kick(format!("{title} · STEP 1 OF {}", later.len() + 1).into());
    g.set_fig(num(&o["pods_left"]).into());
    g.set_fig_label(if left == Some(1) { "POD LEFT TO MOVE" } else { "PODS LEFT TO MOVE" }.into());
    g.set_fig_sub(format!("of {} · {}:{:02} elapsed", num(&o["pods_total"]), elapsed / 60, elapsed % 60).into());
    g.set_seg_total(total.unwrap_or(0) as i32);
    g.set_seg_on(total.zip(left).map_or(0, |(t, l)| t - l) as i32);
    g.set_ns_note(format!("{} to move · {} left", plural(num(&o["pods_total"]), "pod"), num(&o["pods_left"])).into());
    let now = ns_counts(&o["by_namespace"]);
    let mut rows: Vec<Drain> = m
        .tot
        .iter()
        .filter(|(_, t)| **t > 0)
        .map(|(ns, t)| {
            let l = now.get(ns).copied().unwrap_or(0);
            let (state, status) = if l == 0 {
                (2, "Moved".to_string())
            } else if l < *t {
                (1, format!("{l} left"))
            } else {
                (0, "Waiting".into())
            };
            Drain { ns: ns.into(), count: plural(t, "pod").into(), status: status.into(), state }
        })
        .collect();
    let p = &n["pods"];
    if let (Some(t), Some(mv)) = (p["total"].as_i64(), p["movable"].as_i64())
        && t > mv
    {
        rows.push(Drain { ns: plural(t - mv, "pod").into(), count: "this menu, the dashboard, DaemonSets".into(), status: "Stay".into(), state: 3 });
    }
    sync(g.get_drains(), rows);
    let mut steps = vec![step(2, 1, "Cordon and drain", format!("Cordoned at {}. Moving pods, 10–60 s", clock(started)))];
    steps.extend(later.iter().enumerate().map(|(i, (t, x))| step(1, i + 2, *t, *x)));
    sync(g.get_steps(), steps);
    g.set_can_stop(kind == "drain");
    g.set_foot(
        if kind == "drain" {
            format!("You can still cancel: {name} is uncordoned and takes pods again.")
        } else {
            // Talos drains for a reboot or power off: it can't be called back
            format!("Talos is draining {name} for the {}: it can't be cancelled now.", if kind == "reboot" { "reboot" } else { "power off" })
        }
        .into(),
    );
    g.set_view(2);
}

fn going_down(st: &St, g: &Menu) {
    let s = &st.s;
    let (o, n) = (&s["operation"], &s["node"]);
    let name = self::s(&n["name"]);
    let reboot = self::s(&o["kind"]) == "reboot";
    let drained = st.ops.get(&o["started"].as_i64().unwrap_or(0)).and_then(|m| m.drained);
    let moved = format!("{} moved{}", plural(num(&o["pods_total"]), "pod"), drained.map_or(String::new(), |d| format!(" in {d} s")));
    g.set_headline(if reboot { "Rebooting, back in about 2 min" } else { "Unplug the charger when the screen goes dark" }.into());
    g.set_lead(format!("{name} is {}", if reboot { "restarting. This menu comes back with it." } else { "shutting down. About 10 seconds." }).into());
    sync(
        g.get_steps(),
        if reboot {
            vec![
                step(3, 1, "Cordoned and drained", moved),
                step(2, 2, "Rebooting", "Talos is restarting"),
                step(1, 3, "Back in about 2 min", "Then uncordon from this menu"),
            ]
        } else {
            vec![
                step(3, 1, "Cordoned and drained", moved),
                step(2, 2, "Powering off", "Talos is shutting down"),
                step(1, 3, "The screen goes dark", "Then unplug power and Ethernet"),
            ]
        },
    );
    g.set_foot(
        format!(
            "It is too late to cancel.{}\nWhen it is back, uncordon from this menu.",
            if reboot { "" } else { " With a charger connected it starts again by itself. To start it later, hold the power button or plug the charger in." }
        )
        .into(),
    );
    g.set_view(3);
}

fn clock(t: i64) -> String {
    jiff::Timestamp::from_second(t).map(hhmm).unwrap_or_default()
}
