//! # pc-output
//!
//! Virtual controllers presented to the operating system:
//!
//! * **Linux** ([`linux`]) — `uinput` for Xbox identities (evdev), `uhid` for
//!   DualSense, DualShock 4 and Switch Pro with their real HID descriptors;
//!   no driver needed, one udev rule.
//! * **Windows** — the PearBus driver (Rust, KMDF virtual USB bus) attaches
//!   virtual USB devices: XUSB (Xbox 360 and Xbox One identities, XInput),
//!   HID (DualSense, DualShock 4, Switch Pro). [`usb`] defines them; this
//!   crate is the driver's user-mode client and installer.
//! * **macOS** — the PearHID DriverKit extension publishes virtual HID
//!   controllers (Xbox Wireless over Bluetooth, DualSense, DualShock 4,
//!   Switch Pro); [`macos`] is its client, [`macos_ext`] installs it.

#[cfg(target_os = "windows")]
pub mod install;
#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "macos")]
pub mod macos_ext;
#[cfg(target_os = "windows")]
pub mod pearbus;
pub mod usb;

use pc_core::io::VirtualPad;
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
        "PearController driver extension (approved once in System Settings › General › Login Items & Extensions)"
    } else {
        "unsupported platform"
    }
}

/// Whether the platform backend is ready to create virtual pads.
pub fn backend_available() -> bool {
    #[cfg(target_os = "linux")]
    {
        let rw = |p: &str| std::fs::OpenOptions::new().read(true).write(true).open(p).is_ok();
        return rw("/dev/uinput") && rw("/dev/uhid");
    }
    #[cfg(target_os = "windows")]
    {
        return pearbus::available();
    }
    #[cfg(target_os = "macos")]
    {
        return macos::available();
    }
    #[allow(unreachable_code)]
    false
}

/// Create a virtual controller of `kind`; `index` distinguishes several pads.
pub fn create(kind: OutputKind, index: u8) -> std::io::Result<Box<dyn VirtualPad>> {
    #[cfg(target_os = "linux")]
    {
        return linux::create(kind, index);
    }
    #[cfg(target_os = "windows")]
    {
        return pearbus::create(kind, index);
    }
    #[cfg(target_os = "macos")]
    {
        let _ = index;
        return macos::create(kind);
    }
    #[allow(unreachable_code)]
    {
        let _ = (kind, index);
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "system-wide virtual controllers need the PearController DriverKit extension on macOS",
        ))
    }
}
