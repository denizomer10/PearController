//! # pc-output
//!
//! Virtual controllers presented to the operating system (phases C–D):
//!
//! * **Linux** — `uinput` for Xbox identities (evdev), `uhid` for DualSense,
//!   DualShock 4 and Switch Pro with their real HID descriptors
//!   ([`pc_protocols::descriptors`]); no driver needed, one udev rule.
//! * **Windows** — the PearBus driver (Rust, KMDF + UdeCx) attaches virtual
//!   USB devices: XUSB (Xbox 360, XInput), GIP (Xbox One), HID (DualSense,
//!   DualShock 4, Switch Pro). This crate is its user-mode client.
//! * **macOS** — a DriverKit HID extension (requires Apple entitlements);
//!   until then, PearRuntime-hosted games receive pads in-process.

use pc_core::OutputKind;

/// Emulation targets this platform can provide once its backend is installed.
pub fn supported_outputs() -> &'static [OutputKind] {
    const ALL: &[OutputKind] = &[
        OutputKind::Xbox360,
        OutputKind::XboxOne,
        OutputKind::DualShock4,
        OutputKind::DualSense,
        OutputKind::SwitchPro,
    ];
    if cfg!(any(target_os = "linux", target_os = "windows", target_os = "macos")) {
        ALL
    } else {
        &[]
    }
}

/// What the user must install for system-wide emulation on this platform.
pub fn requirement() -> &'static str {
    if cfg!(target_os = "linux") {
        "udev rule granting access to /dev/uinput and /dev/uhid (installed by PearController on first run)"
    } else if cfg!(target_os = "windows") {
        "PearBus driver (installed by PearController on first run; needs one administrator prompt)"
    } else if cfg!(target_os = "macos") {
        "PearController DriverKit extension (approved once in System Settings › Privacy & Security)"
    } else {
        "unsupported platform"
    }
}
