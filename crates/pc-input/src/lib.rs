//! # pc-input
//!
//! Physical controller discovery and input:
//!
//! * **macOS** — IOKit `IOHIDManager`, raw input-report callbacks on a
//!   dedicated user-interactive thread.
//! * **Linux** — `hidraw` for full-fidelity reports, `evdev` for pads bound
//!   to kernel drivers without a hidraw node (wired Xbox via `xpad`).
//! * **Windows** — HID with overlapped reads, XInput for Xbox pads.
//!
//! Backends decode reports with [`Decoder`] on the thread that received
//! them and hand the result to a [`Sink`] immediately — no queues.

pub mod decoder;

#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "windows")]
pub mod windows;

pub use decoder::{Decoder, InitStep};
pub use pc_core::io::{DeviceInfo, Transport};

use pc_core::PadState;

/// Receives device events. Called on backend threads; must be fast.
pub trait Sink: Send + Sync + 'static {
    fn connected(&self, info: &DeviceInfo);
    fn disconnected(&self, id: &str);
    /// A new state for device `id` (timestamped with [`pc_core::time::now_us`]).
    fn state(&self, id: &str, state: &PadState);
}

/// A running input backend; dropping it stops the backend.
pub trait Backend: Send {
    /// Names of the OS APIs in use.
    fn apis(&self) -> &'static [&'static str];
}

/// Input APIs used on this platform.
pub const BACKENDS: &[&str] = if cfg!(target_os = "windows") {
    &["HID", "XInput"]
} else if cfg!(target_os = "macos") {
    &["IOKit HID"]
} else {
    &["hidraw", "evdev"]
};

/// Start the platform's input backend.
pub fn start(sink: std::sync::Arc<dyn Sink>) -> std::io::Result<Box<dyn Backend>> {
    #[cfg(target_os = "macos")]
    {
        return macos::HidBackend::start(sink).map(|b| Box::new(b) as Box<dyn Backend>);
    }
    #[cfg(target_os = "linux")]
    {
        return linux::LinuxBackend::start(sink).map(|b| Box::new(b) as Box<dyn Backend>);
    }
    #[cfg(target_os = "windows")]
    {
        return windows::WindowsBackend::start(sink).map(|b| Box::new(b) as Box<dyn Backend>);
    }
    #[allow(unreachable_code)]
    {
        let _ = sink;
        Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "no input backend for this platform yet"))
    }
}
