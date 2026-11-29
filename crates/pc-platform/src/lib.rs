//! # pc-platform
//!
//! Operating-system services used by the app and the backends:
//! settings location, and (next phases) real-time thread priority
//! (Windows MMCSS, macOS time-constraint QoS, Linux SCHED_FIFO via rtkit),
//! device hot-plug notifications, system tray and launch-at-login.

use std::path::PathBuf;

/// Human-readable name of the running platform.
pub const PLATFORM: &str = if cfg!(target_os = "windows") {
    "Windows"
} else if cfg!(target_os = "macos") {
    "macOS"
} else if cfg!(target_os = "linux") {
    "Linux"
} else {
    "unsupported"
};

/// Per-user configuration directory:
/// `%APPDATA%\PearController` · `~/Library/Application Support/PearController` ·
/// `$XDG_CONFIG_HOME/pear-controller` (default `~/.config/pear-controller`).
pub fn config_dir() -> Option<PathBuf> {
    let env = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    if cfg!(target_os = "windows") {
        env("APPDATA").map(|p| p.join("PearController"))
    } else if cfg!(target_os = "macos") {
        env("HOME").map(|p| p.join("Library/Application Support/PearController"))
    } else {
        env("XDG_CONFIG_HOME").or_else(|| env("HOME").map(|h| h.join(".config"))).map(|p| p.join("pear-controller"))
    }
}

/// Path of the settings file.
pub fn settings_path() -> Option<PathBuf> {
    config_dir().map(|d| d.join("settings.ini"))
}

/// Load settings (defaults when the file is missing); returns parse warnings.
pub fn load_settings() -> (pc_core::config::Settings, Vec<String>) {
    match settings_path().and_then(|p| std::fs::read_to_string(p).ok()) {
        Some(text) => pc_core::config::Settings::from_ini(&text),
        None => (pc_core::config::Settings::default(), Vec::new()),
    }
}

/// Save settings atomically (write a temporary file, then rename).
pub fn save_settings(s: &pc_core::config::Settings) -> std::io::Result<()> {
    let path = settings_path().ok_or_else(|| std::io::Error::other("no configuration directory"))?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("ini.tmp");
    std::fs::write(&tmp, s.to_ini())?;
    std::fs::rename(tmp, path)
}

#[cfg(test)]
mod tests {
    #[test]
    fn config_dir_is_named() {
        if let Some(d) = super::config_dir() {
            let name = d.file_name().unwrap().to_string_lossy().to_lowercase();
            assert!(name.contains("pear"), "{d:?}");
        }
    }
}
