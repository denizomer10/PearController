//! PearController — low-latency, cross-platform gamepad translation.
//!
//! Until the Slint interface lands (phase E) the binary offers:
//!
//! * `PearController` — platform summary and settings;
//! * `PearController --monitor [seconds]` — live view of connected controllers.

use pc_core::io::DeviceInfo;
use pc_core::latency::RateMeter;
use pc_core::{Buttons, OutputKind, PadState};
use pc_input::Sink;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--monitor") => monitor(args.get(1).and_then(|s| s.parse().ok())),
        Some("--help" | "-h") => {
            println!("usage: PearController [--monitor [seconds]]");
        }
        _ => summary(),
    }
}

fn summary() {
    let (settings, warnings) = pc_platform::load_settings();
    println!("PearController {} on {}", env!("CARGO_PKG_VERSION"), pc_platform::PLATFORM);
    for w in &warnings {
        eprintln!("settings: {w}");
    }
    if let Some(path) = pc_platform::settings_path() {
        println!("settings: {}", path.display());
    }
    println!("input backends: {}", pc_input::BACKENDS.join(", "));
    let outputs: Vec<&str> = pc_output::supported_outputs().iter().map(|o: &OutputKind| o.display_name()).collect();
    println!("emulation targets: {}", outputs.join(", "));
    println!("requires: {}", pc_output::requirement());
    for p in &settings.profiles {
        println!("profile \"{}\" → {}", p.name, p.output.display_name());
    }
}

struct DeviceView {
    name: String,
    rate: RateMeter,
    last_print: Instant,
    last_us: u64,
    max_gap_us: u64,
}

/// Prints device events, throttled to ~10 lines per second per device.
struct Monitor {
    devices: Mutex<HashMap<String, DeviceView>>,
}

fn pressed_names(b: Buttons) -> String {
    let names: Vec<&str> = b.iter().filter_map(|x| x.name()).collect();
    if names.is_empty() {
        "-".into()
    } else {
        names.join(" ")
    }
}

impl Sink for Monitor {
    fn connected(&self, info: &DeviceInfo) {
        println!(
            "+ {} [{}] {:?} {:04x}:{:04x} id={}",
            info.name,
            info.kind.display_name(),
            info.transport,
            info.vendor_id,
            info.product_id,
            info.id
        );
        self.devices.lock().unwrap().insert(
            info.id.clone(),
            DeviceView {
                name: info.name.clone(),
                rate: RateMeter::default(),
                last_print: Instant::now() - Duration::from_secs(1),
                last_us: 0,
                max_gap_us: 0,
            },
        );
    }

    fn disconnected(&self, id: &str) {
        if let Some(d) = self.devices.lock().unwrap().remove(id) {
            println!("- {} ({id})", d.name);
        }
    }

    fn state(&self, id: &str, s: &PadState) {
        let mut map = self.devices.lock().unwrap();
        let Some(d) = map.get_mut(id) else { return };
        let hz = d.rate.tick();
        if d.last_us != 0 {
            d.max_gap_us = d.max_gap_us.max(s.timestamp_us - d.last_us);
        }
        d.last_us = s.timestamp_us;
        if d.last_print.elapsed() < Duration::from_millis(100) {
            return;
        }
        d.last_print = Instant::now();
        let motion = s
            .motion
            .map(|m| format!(" gyro=({:+6.0},{:+6.0},{:+6.0})", m.gyro[0], m.gyro[1], m.gyro[2]))
            .unwrap_or_default();
        let battery = s.battery.percent.map(|p| format!(" bat={p}%")).unwrap_or_default();
        println!(
            "  {:<24} {:>4} Hz gap≤{:>5}µs  L({:+6},{:+6}) R({:+6},{:+6}) LT{:>3}% RT{:>3}%{motion}{battery}  [{}]",
            d.name.chars().take(24).collect::<String>(),
            hz,
            d.max_gap_us,
            s.lx,
            s.ly,
            s.rx,
            s.ry,
            s.lt as u32 * 100 / 65535,
            s.rt as u32 * 100 / 65535,
            pressed_names(s.buttons)
        );
        d.max_gap_us = 0;
    }
}

fn monitor(seconds: Option<u64>) {
    println!("PearController monitor on {} — connect a controller (Ctrl+C to quit)", pc_platform::PLATFORM);
    let sink = Arc::new(Monitor { devices: Mutex::new(HashMap::new()) });
    let backend = match pc_input::start(sink) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("input backend failed: {e}");
            std::process::exit(1);
        }
    };
    println!("input: {}", backend.apis().join(", "));
    match seconds {
        Some(s) => std::thread::sleep(Duration::from_secs(s)),
        None => loop {
            std::thread::park();
        },
    }
}
