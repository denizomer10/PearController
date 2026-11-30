//! PearController — low-latency, cross-platform gamepad translation.
//!
//! * `PearController` — the Slint user interface;
//! * `PearController --headless` — translate without a window;
//! * `PearController --monitor [seconds]` — print live input of connected controllers;
//! * `PearController --summary` — platform summary and settings.

// No console window for the GUI on Windows; CLI modes attach to the parent console.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod gui;

use pc_core::io::DeviceInfo;
use pc_core::latency::RateMeter;
use pc_core::{Buttons, OutputKind, PadState};
use pc_input::Sink;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    pc_platform::keep_responsive();
    if args.first().is_some_and(|a| a != "--demo") {
        attach_console();
    }
    match args.first().map(String::as_str) {
        Some("--monitor") => monitor(args.get(1).and_then(|s| s.parse().ok())),
        Some("--summary") => summary(),
        Some("--headless") => headless(),
        #[cfg(windows)]
        Some("--install-driver") => {
            let r = pc_output::install::install_elevated();
            if let Err(e) = &r {
                eprintln!("PearBus installation failed: {e}");
            }
            std::process::exit(pc_output::install::exit_code(&r));
        }
        #[cfg(windows)]
        Some("--uninstall-driver") => {
            let r = pc_output::install::uninstall_elevated();
            std::process::exit(pc_output::install::exit_code(&r));
        }
        #[cfg(target_os = "macos")]
        Some("--xbox360") => xbox360_cli(&args[1..]),
        Some("--help" | "-h") => {
            println!("usage: PearController [--headless | --monitor [seconds] | --summary | --install-driver | --uninstall-driver]");
        }
        None | Some("--demo") => {
            if let Err(e) = gui::run(args.first().is_some_and(|a| a == "--demo")) {
                eprintln!("PearController: cannot open the window ({e}); try --headless");
                std::process::exit(1);
            }
        }
        Some(other) => {
            eprintln!("unknown option {other}; see --help");
            std::process::exit(2);
        }
    }
}

/// Hide physical pads only when a virtual controller can replace them:
/// otherwise games would be left with no controller at all.
/// `PEARCONTROLLER_FORCE_HIDE=1` forces it (testing).
pub(crate) fn effective_hide(setting: bool) -> bool {
    if std::env::var("PEARCONTROLLER_FORCE_HIDE").is_ok_and(|v| v == "1") {
        return true;
    }
    setting && pc_output::backend_available()
}

/// `--xbox360 [<app or bundle id> on|off]`: Apple's per-game Xbox 360 mode.
#[cfg(target_os = "macos")]
fn xbox360_cli(args: &[String]) {
    use pc_output::macos_games as games;
    match args {
        [] => match games::games() {
            Ok(list) => {
                for g in list {
                    println!("{:<40} {:<32} {}", g.title, g.bundle_id, if g.xbox360 { "Xbox 360" } else { "off" });
                }
            }
            Err(e) => eprintln!("{e}"),
        },
        [app, mode] if mode == "on" || mode == "off" => {
            let apps = games::installed_apps();
            let found = apps.iter().find(|a| a.bundle_id == *app || a.name.eq_ignore_ascii_case(app));
            let (bundle, title) = match found {
                Some(a) => (a.bundle_id.clone(), a.name.clone()),
                None => (app.clone(), app.clone()),
            };
            match games::set_xbox360_and_wait(&bundle, &title, mode == "on", 5.0) {
                Ok(()) => println!("{title} ({bundle}): Xbox 360 mode {mode}"),
                Err(e) => {
                    eprintln!("{title}: {e}");
                    std::process::exit(1);
                }
            }
        }
        _ => {
            eprintln!("usage: PearController --xbox360 [<app name or bundle id> on|off]");
            std::process::exit(2);
        }
    }
}

#[cfg(windows)]
fn attach_console() {
    extern "system" {
        fn AttachConsole(pid: u32) -> i32;
    }
    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
}

#[cfg(not(windows))]
fn attach_console() {}

/// Translate controllers with the saved settings and no window.
fn headless() {
    let (settings, warnings) = pc_platform::load_settings();
    for w in &warnings {
        eprintln!("settings: {w}");
    }
    pc_input::set_hide_physical(effective_hide(settings.general.hide_physical));
    pc_input::set_high_priority(settings.general.high_priority);
    let kbm_profile = settings.kbm.clone();
    let engine = pc_engine::Engine::new(settings);
    let backend = match pc_input::start(engine.sink()) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("input backend failed: {e}");
            std::process::exit(1);
        }
    };
    println!("PearController headless on {} ({}) — Ctrl+C to quit", pc_platform::PLATFORM, backend.apis().join(", "));
    let _kbm = if kbm_profile.enabled {
        let toggle = pc_core::kbm::key_name(kbm_profile.toggle_key).unwrap_or_default().to_uppercase();
        match pc_engine::KbmController::start(engine.sink(), kbm_profile) {
            Ok(c) => {
                println!("keyboard & mouse controller ready — press {toggle} to capture");
                Some(c)
            }
            Err(e) => {
                eprintln!("keyboard & mouse capture unavailable: {e}");
                None
            }
        }
    } else {
        None
    };
    loop {
        std::thread::sleep(std::time::Duration::from_secs(5));
        for d in engine.devices() {
            println!(
                "  {:<28} → {:<22} {}{}",
                d.info.name,
                d.output.display_name(),
                if d.output_active { "active" } else { "inactive" },
                d.error.map(|e| format!(" ({e})")).unwrap_or_default()
            );
        }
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
    fn connected(&self, info: &DeviceInfo, _feedback: Option<Box<dyn pc_input::FeedbackSink>>) {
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
    // Monitoring only reads: never hide controllers unless forced for testing.
    pc_input::set_hide_physical(effective_hide(false));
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
