//! The dashboard's pages as native windows of one process, without a web engine.
//!
//!     pyxis-kiosk <app_id> <title>=<url>...
//!
//! Each page is a window titled <title> with the Wayland app_id <app_id>: sway's `assign` rules put each on its
//! workspace. The url's path picks what it shows: /trmnl the TRMNL screen; /menu the power menu, whose backend
//! (power.rs) serves its API on the url's host and port; anything else is a cluster's dashboard (dashboard.py's
//! /api/state, with the url's query).
//! Closing a window (the slideshow does when a workspace stays black) ends the process, and its pod restarts it.

use std::time::Duration;

use serde_json::Value;
use slint::winit_030::winit::platform::wayland::WindowAttributesExtWayland;
use slint::{ComponentHandle, Model, ModelRc, VecModel};

slint::include_modules!();

mod cluster;
mod menu;
mod power;
mod trmnl;

fn main() -> Result<(), slint::PlatformError> {
    let mut args = std::env::args().skip(1);
    let app_id = args.next().expect("usage: pyxis-kiosk <app_id> <title>=<url>...");
    // software rendering into shared memory: no GPU buffers, no GL driver in the process
    let id = app_id.clone();
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("software".into())
        .with_winit_window_attributes_hook(move |a| a.with_name(id.clone(), ""))
        .select()?;
    // the components must outlive the event loop: keep their handles
    let mut pages: Vec<Box<dyn std::any::Any>> = vec![];
    for arg in args {
        let (title, url) = arg.split_once('=').expect("<title>=<url>");
        let (origin, rest) = url
            .find("://")
            .and_then(|i| url[i + 3..].find('/').map(|j| i + 3 + j))
            .map_or((url, "/"), |i| url.split_at(i));
        let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
        pages.push(match path {
            "/trmnl" => show(trmnl::page(title, origin))?,
            "/menu" => show(menu::page(title, origin, &app_id))?,
            _ => show(cluster::page(title, origin, query))?,
        });
    }
    slint::run_event_loop_until_quit()
}

fn show<C: ComponentHandle + 'static>(ui: C) -> Result<Box<dyn std::any::Any>, slint::PlatformError> {
    ui.window().on_close_requested(|| {
        let _ = slint::quit_event_loop();
        slint::CloseRequestResponse::HideWindow
    });
    ui.show()?;
    Ok(Box::new(ui))
}

/// An HTTP client that answers within 5 s.
fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(5)))
        .http_status_as_error(false)
        .user_agent("pyxis-kiosk")
        .build()
        .into()
}

/// GET a JSON document; None when it can't be had.
fn get_json(agent: &ureq::Agent, url: &str) -> Option<Value> {
    let mut r = agent.get(url).call().ok()?;
    if r.status() != 200 {
        return None;
    }
    r.body_mut().read_json().ok()
}

fn s(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

/// Brings a model up to `rows`, touching only the rows that changed: unchanged rows don't redraw.
fn sync<T: Clone + PartialEq + 'static>(model: ModelRc<T>, rows: Vec<T>) {
    let m = model.as_any().downcast_ref::<VecModel<T>>().expect("a VecModel");
    for (i, row) in rows.iter().enumerate() {
        match m.row_data(i) {
            Some(old) if old == *row => {}
            Some(_) => m.set_row_data(i, row.clone()),
            None => m.push(row.clone()),
        }
    }
    while m.row_count() > rows.len() {
        m.remove(m.row_count() - 1);
    }
}

fn model<T: Clone + 'static>() -> ModelRc<T> {
    ModelRc::new(VecModel::default())
}

/// Local time (TZ) as HH:MM.
fn hhmm(t: jiff::Timestamp) -> String {
    t.to_zoned(jiff::tz::TimeZone::system()).strftime("%H:%M").to_string()
}
