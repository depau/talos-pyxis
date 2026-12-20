//! A cluster's dashboard: dashboard.py's /api/state every 2 s.

use std::{thread, time::Duration};

use serde_json::Value;
use slint::{ComponentHandle, Image};

use crate::{Cluster, ClusterPage, NodeRow, Res, Row, agent, get_json, hhmm, model, s, sync};

const GIB: f64 = (1u64 << 30) as f64;

pub fn page(title: &str, origin: &str, query: &str) -> ClusterPage {
    let ui = ClusterPage::new().unwrap();
    ui.set_page_title(title.into());
    let g = ui.global::<Cluster>();
    g.set_name(title.to_uppercase().into()); // the page's name until the server tells the cluster's
    g.set_cpu_ticks(model());
    g.set_memory_ticks(model());
    g.set_disk_ticks(model());
    g.set_nodes(model());
    g.set_attention(model());
    g.set_events(model());
    let (weak, state, origin) = (ui.as_weak(), format!("{origin}/api/state?{query}"), origin.to_string());
    thread::spawn(move || {
        let agent = agent();
        let mut logo: Option<String> = None;
        loop {
            let st = get_json(&agent, &state);
            // the cluster's logo, once: the server's icon, drawn in the ink colour
            let name = st.as_ref().map(|v| s(&v["cluster"]["name"]).to_string()).filter(|n| !n.is_empty());
            let svg = match name {
                Some(n) if logo.as_ref() != Some(&n) => {
                    // asked again only if the server didn't answer: a cluster without an icon has none
                    let r = agent.get(format!("{origin}/icons/{n}.svg")).call().ok();
                    if r.is_some() {
                        logo = Some(n);
                    }
                    r.filter(|r| r.status() == 200)
                        .and_then(|mut r| r.body_mut().read_to_string().ok())
                        .map(|svg| svg.replace("currentColor", "#e2e6e6"))
                }
                _ => None,
            };
            let _ = weak.upgrade_in_event_loop(move |ui| {
                let g = ui.global::<Cluster>();
                if let Some(svg) = svg.and_then(|svg| Image::load_from_svg_data(svg.as_bytes()).ok()) {
                    g.set_logo(svg);
                }
                apply(&g, st)
            });
            thread::sleep(Duration::from_secs(2));
        }
    });
    ui
}

/// 0, or 1 (amber) from 80 %, 2 (red) from 90 %.
fn level(f: f64) -> i32 {
    if f >= 0.9 {
        2
    } else if f >= 0.8 {
        1
    } else {
        0
    }
}

fn frac(r: &Value) -> f64 {
    let t = r["total"].as_f64().unwrap_or(0.0);
    if t > 0.0 { r["used"].as_f64().unwrap_or(0.0) / t } else { 0.0 }
}

/// `x` with `d` decimals, halves rounded up like JavaScript's toFixed (Rust's formatting rounds them to even).
fn fixed(x: f64, d: usize) -> String {
    let p = 10f64.powi(d as i32);
    format!("{:.d$}", (x * p).round() / p)
}

fn since(iso: &str) -> String {
    let Ok(t) = iso.parse::<jiff::Timestamp>() else { return String::new() };
    let s = jiff::Timestamp::now().as_second() - t.as_second();
    match s {
        ..3600 => format!("{}m", (s / 60).max(1)),
        ..86400 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86400),
    }
}

fn apply(g: &Cluster, st: Option<Value>) {
    let Some(st) = st else { return g.set_error("dashboard unreachable".into()) };
    let c = &st["cluster"];
    if !c.is_object() {
        return g.set_error(s(&st["error"]).into());
    }
    g.set_name(s(&c["name"]).to_uppercase().into());
    // never reached yet (e.g. no token yet): the name and the error, nothing else
    let Some(nodes) = st["nodes"].as_array() else {
        return g.set_error(format!("unreachable: {}", s(&st["error"])).into());
    };
    let os = s(&c["os"]);
    g.set_os(os.strip_prefix("Talos (").and_then(|o| o.strip_suffix(')')).unwrap_or(os).into());
    g.set_kubernetes(s(&c["kubernetes"]).into());
    let (ready, total) = (c["ready"].as_i64().unwrap_or(0), c["nodes"].as_i64().unwrap_or(0));
    g.set_ready(format!("{ready}/{total}").into());
    g.set_all_ready(ready == total);
    g.set_error(match s(&st["error"]) {
        "" => "".into(),
        e => format!("stale: {e}").into(),
    });

    let res = |key: &str, unit: &str, fmt: &dyn Fn(f64) -> String| {
        let r = &st[key];
        let f = frac(r);
        let ticks = if nodes.len() > 1 { nodes.iter().map(|n| frac(&n[key]) as f32).collect() } else { vec![] };
        let abs = format!(
            "{} / {} {unit}",
            fmt(r["used"].as_f64().unwrap_or(0.0)),
            fmt(r["total"].as_f64().unwrap_or(0.0))
        );
        (Res { frac: f as f32, abs: abs.into(), tone: level(f) }, ticks)
    };
    let (cpu, t) = res("cpu", "cores", &|v| fixed(v, 1));
    g.set_cpu(cpu);
    sync(g.get_cpu_ticks(), t);
    let (memory, t) = res("memory", "GiB", &|v| fixed(v / GIB, 1));
    g.set_memory(memory);
    sync(g.get_memory_ticks(), t);
    let (disk, t) = res("disk", "GiB", &|v| {
        let v = v / GIB;
        fixed(v, if v < 10.0 { 1 } else { 0 })
    });
    g.set_disk(disk);
    sync(g.get_disk_ticks(), t);

    let cell = |r: &Value| {
        let f = frac(r);
        if r["total"].as_f64().unwrap_or(0.0) > 0.0 {
            (format!("{}%", (100.0 * f).round()).into(), level(f))
        } else {
            ("–".into(), 0)
        }
    };
    let rows = nodes
        .iter()
        .map(|n| {
            let up = n["ready"].as_bool().unwrap_or(false);
            let dash = || ("–".into(), 0);
            let (cpu, cpu_tone) = if up { cell(&n["cpu"]) } else { dash() };
            let (memory, memory_tone) = if up { cell(&n["memory"]) } else { dash() };
            let (disk, disk_tone) = if up { cell(&n["disk"]) } else { dash() };
            NodeRow {
                name: s(&n["name"]).into(),
                down: !up,
                cpu,
                cpu_tone,
                memory,
                memory_tone,
                disk,
                disk_tone,
                pods: n["pods"].to_string().into(),
                kubelet: s(&n["kubelet"]).into(),
                since: format!("{}{}", if up { "" } else { "down " }, since(s(&n["since"]))).into(),
            }
        })
        .collect();
    sync(g.get_nodes(), rows);

    let live: Vec<&Value> = st["pods"].as_array().into_iter().flatten().filter(|p| s(&p["state"]) != "stopped").collect();
    let by = |state: &'static str| live.iter().copied().filter(move |p| s(&p["state"]) == state);
    g.set_running(by("ok").count() as i32);
    g.set_starting(by("pending").count() as i32);
    g.set_failing(by("bad").count() as i32);
    g.set_loaded(true);
    let attention = by("bad")
        .chain(by("pending"))
        .take(4)
        .map(|p| {
            let restarts = p["restarts"].as_i64().unwrap_or(0);
            let why = match s(&p["reason"]) {
                "" => s(&p["phase"]),
                r => r,
            };
            Row {
                t: s(&p["ready"]).into(),
                what: s(&p["name"]).into(),
                sub: s(&p["namespace"]).into(),
                why: if restarts > 0 { format!("{why} ↻{restarts}") } else { why.to_string() }.into(),
                tone: if s(&p["state"]) == "bad" { 2 } else { 1 },
            }
        })
        .collect();
    sync(g.get_attention(), attention);
    let events = st["events"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|e| Row {
            t: s(&e["time"]).parse().map(hhmm).unwrap_or_default().into(),
            why: s(&e["reason"]).into(),
            what: s(&e["object"]).into(),
            sub: s(&e["message"]).into(),
            tone: 1,
        })
        .collect();
    sync(g.get_events(), events);
}
