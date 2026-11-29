//! # pc-input
//!
//! Physical controller discovery and input, one module per OS (phase B):
//!
//! * **Windows** — HID (`SetupDi`/`HidD`, overlapped `ReadFile`), XInput for
//!   Xbox pads, WinRT Bluetooth LE for Switch 2.
//! * **macOS** — IOKit `IOHIDManager` with input-report callbacks,
//!   CoreBluetooth for Switch 2, IOUSBHost for wired Xbox 360 pads.
//! * **Linux** — `hidraw` for full-fidelity reports, `evdev` fallback,
//!   BlueZ for Switch 2, udev hot-plug.
//!
//! Every backend runs one event-driven thread per device and hands parsed
//! [`pc_core::PadState`]s straight to the mapper on that same thread.

pub use pc_core::io::{DeviceInfo, InputEvent, Transport};

/// Input APIs used on this platform.
pub const BACKENDS: &[&str] = if cfg!(target_os = "windows") {
    &["HID", "XInput", "WinRT Bluetooth LE"]
} else if cfg!(target_os = "macos") {
    &["IOKit HID", "CoreBluetooth", "IOUSBHost"]
} else {
    &["hidraw", "evdev", "BlueZ"]
};
