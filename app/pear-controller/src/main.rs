//! PearController — low-latency, cross-platform gamepad translation.
//!
//! Phase A entry point: loads the settings and reports what this platform
//! supports. The Slint user interface arrives in phase E.

use pc_core::OutputKind;

fn main() {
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
