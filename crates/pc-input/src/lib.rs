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
pub mod feedback;
pub mod kbm;

#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "windows")]
pub mod windows;

pub use decoder::{Decoder, InitStep};
pub use feedback::FeedbackEncoder;
pub use kbm::{kbm_permission, start_kbm, KbmSink};
pub use pc_core::io::{DeviceInfo, FeedbackSink, Transport};

use pc_core::PadState;

/// Receives device events. Called on backend threads; must be fast.
pub trait Sink: Send + Sync + 'static {
    /// A device appeared; `feedback` writes rumble/LEDs back to it when supported.
    fn connected(&self, info: &DeviceInfo, feedback: Option<Box<dyn FeedbackSink>>);
    fn disconnected(&self, id: &str);
    /// A new state for device `id` (timestamped with [`pc_core::time::now_us`]).
    fn state(&self, id: &str, state: &PadState);
}

/// A running input backend; dropping it stops the backend.
pub trait Backend: Send {
    /// Names of the OS APIs in use.
    fn apis(&self) -> &'static [&'static str];
}

static HIDE_PHYSICAL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Hide physical controllers from other applications while PearController
/// reads them (Linux: exclusive `EVIOCGRAB` of their evdev nodes; macOS:
/// IOHIDManager seize), so games see only the virtual controller. Takes
/// effect for devices opened afterwards (macOS: when the backend starts).
pub fn set_hide_physical(on: bool) {
    HIDE_PHYSICAL.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn hide_physical() -> bool {
    HIDE_PHYSICAL.load(std::sync::atomic::Ordering::Relaxed)
}

static HIGH_PRIORITY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// Run input threads at elevated priority (macOS user-interactive QoS,
/// Linux nice -10 when permitted, Windows time-critical).
pub fn set_high_priority(on: bool) {
    HIGH_PRIORITY.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn high_priority() -> bool {
    HIGH_PRIORITY.load(std::sync::atomic::Ordering::Relaxed)
}

/// Raise the calling input thread's priority if enabled; failures are ignored.
#[cfg(target_os = "linux")]
pub(crate) fn boost_current_thread() {
    extern "C" {
        fn setpriority(which: i32, who: u32, prio: i32) -> i32;
    }
    if high_priority() {
        // On Linux PRIO_PROCESS with who = 0 applies to the calling thread.
        unsafe { setpriority(0, 0, -10) };
    }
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
