//! Keyboard & mouse capture for the keyboard/mouse → gamepad controller.
//!
//! * **macOS** — a `CGEventTap` at the HID level (needs the Accessibility
//!   permission); captured events are dropped, the cursor is pinned.
//! * **Windows** — low-level keyboard and mouse hooks (`WH_KEYBOARD_LL`,
//!   `WH_MOUSE_LL`); captured events are swallowed before any application
//!   (including Raw Input readers) sees them.
//! * **Linux** — evdev keyboards and mice, exclusively grabbed
//!   (`EVIOCGRAB`) while capturing.
//!
//! Backends translate OS codes to HID usages and ask the [`KbmSink`]
//! whether to hide each event; the sink decides (capture on/off, toggle key).

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

use crate::Backend;
pub use pc_core::kbm::KbmEvent;
use std::sync::Arc;

/// Receives keyboard & mouse events on the capture thread; must be fast.
pub trait KbmSink: Send + Sync + 'static {
    /// Handle an event; `true` hides it from every other application.
    fn event(&self, ev: KbmEvent) -> bool;
    /// Whether input is currently being captured (Linux grabs devices then).
    fn capturing(&self) -> bool;
}

/// Whether this process may capture keyboard & mouse. On macOS this asks
/// for the Accessibility permission (shows the system prompt once).
pub fn kbm_permission(prompt: bool) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        return macos::permission(prompt);
    }
    #[allow(unreachable_code)]
    {
        let _ = prompt;
        Ok(())
    }
}

/// Start capturing keyboard & mouse; dropping the result stops it.
pub fn start_kbm(sink: Arc<dyn KbmSink>) -> std::io::Result<Box<dyn Backend>> {
    #[cfg(target_os = "macos")]
    {
        return Ok(Box::new(macos::KbmTap::start(sink)?));
    }
    #[cfg(target_os = "windows")]
    {
        return Ok(Box::new(windows::KbmHooks::start(sink)?));
    }
    #[cfg(target_os = "linux")]
    {
        return Ok(Box::new(linux::KbmEvdev::start(sink)?));
    }
    #[allow(unreachable_code)]
    {
        let _ = sink;
        Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "keyboard & mouse capture is not supported here"))
    }
}
