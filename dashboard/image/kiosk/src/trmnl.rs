//! The TRMNL screen: dashboard.py's /api/trmnl every 5 s, and its /trmnl/image when the version changes, inverted
//! (e-ink screens are black on white; the OLED shows it white on black).

use std::{thread, time::Duration};

use slint::{ComponentHandle, Image, Rgb8Pixel, SharedPixelBuffer};

use crate::{TrmnlPage, agent, get_json, s};

pub fn page(title: &str, origin: &str) -> TrmnlPage {
    let ui = TrmnlPage::new().unwrap();
    ui.set_page_title(title.into());
    let (weak, origin) = (ui.as_weak(), origin.to_string());
    thread::spawn(move || {
        let agent = agent();
        let mut version = 0;
        loop {
            let (error, screen) = match get_json(&agent, &format!("{origin}/api/trmnl")) {
                None => ("unreachable".to_string(), None),
                Some(st) => {
                    let v = st["version"].as_i64().unwrap_or(0);
                    let screen = (v != 0 && v != version).then(|| fetch(&agent, &format!("{origin}/trmnl/image?v={v}"))).flatten();
                    if screen.is_some() {
                        version = v;
                    }
                    (s(&st["error"]).to_string(), screen)
                }
            };
            let _ = weak.upgrade_in_event_loop(move |ui| {
                ui.set_error(error.into());
                if let Some(screen) = screen {
                    ui.set_screen(Image::from_rgb8(screen));
                }
            });
            thread::sleep(Duration::from_secs(5));
        }
    });
    ui
}

fn fetch(agent: &ureq::Agent, url: &str) -> Option<SharedPixelBuffer<Rgb8Pixel>> {
    let mut r = agent.get(url).call().ok().filter(|r| r.status() == 200)?;
    let png = r.body_mut().read_to_vec().ok()?;
    let img = image::load_from_memory(&png).ok()?.into_rgba8();
    // inverted, then over the black ground: what a browser shows for `filter: invert(1)`
    let rgb: Vec<u8> = img.pixels().flat_map(|p| [0, 1, 2].map(|i| ((255 - p[i] as u16) * p[3] as u16 / 255) as u8)).collect();
    Some(SharedPixelBuffer::clone_from_slice(&rgb, img.width(), img.height()))
}
