//! macOS virtual controllers through Apple's CoreHID (`HIDVirtualDevice`).
//!
//! No driver or system extension: CoreHID (macOS 15+) publishes virtual HID
//! devices directly, through a small Swift bridge (`macos/VirtualHID.swift`,
//! CoreHID has no C API). PearController hands it each device's identity
//! (vendor/product ids, names, HID report descriptor, feature reports) and
//! its input reports; host output (rumble, LEDs, feature writes) comes back
//! for the Rust emulation:
//!
//! * DualSense, DualShock 4, Switch Pro — the same HID emulation as the
//!   PearBus USB identities ([`crate::usb::UsbDevice`]);
//! * Xbox One / Xbox 360 — an Xbox Wireless Controller over Bluetooth HID
//!   (the identity macOS games and SDL know).
//!
//! Apple requires the `com.apple.developer.hid.virtual.device` entitlement;
//! unsigned builds cannot create devices (see [`available`]).

use crate::usb::UsbDevice;
use pc_core::io::{Feedback, VirtualPad};
use pc_core::{OutputKind, PadState};
use pc_protocols::{descriptors, xbox};
use pearbus_proto::{Output, OutputKind as OutKind};
use std::collections::VecDeque;
use std::ffi::{c_char, c_void};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

const MAX_OUTPUT: usize = 512;

/// The identity the extension needs to publish a HID device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HidIdentity {
    pub serial: u32,
    pub vendor_id: u16,
    pub product_id: u16,
    pub version: u16,
    /// 0 = USB, 1 = Bluetooth.
    pub transport: u8,
    pub manufacturer: String,
    pub product: String,
    pub serial_number: String,
    pub descriptor: Vec<u8>,
    pub features: Vec<(u8, Vec<u8>)>,
}

enum Emu {
    /// HID identities shared with PearBus (DualSense, DualShock 4, Switch Pro).
    Hid(Box<UsbDevice>),
    XboxBt,
}

impl Emu {
    fn input_report(&mut self, s: &PadState) -> Option<Vec<u8>> {
        match self {
            Emu::Hid(d) => d.input_report(s),
            Emu::XboxBt => Some(xbox::bt_encode(s).to_vec()),
        }
    }

    fn handle_output(&mut self, out: &Output, s: &PadState) -> (Vec<Vec<u8>>, Vec<Feedback>) {
        match self {
            Emu::Hid(d) => d.handle_output(out, s),
            Emu::XboxBt => (Vec::new(), xbox::bt_parse_output(&out.data)),
        }
    }
}

/// Identity and emulator for `kind` on macOS.
fn identity_for(kind: OutputKind, serial: u32) -> Option<(HidIdentity, Emu)> {
    let serial_number = format!("PC{serial:08X}");
    match kind {
        OutputKind::Off => None,
        OutputKind::Xbox360 | OutputKind::XboxOne => Some((
            HidIdentity {
                serial,
                // Xbox One S controller, Bluetooth firmware 5 (same report layout as Series).
                vendor_id: 0x045E,
                product_id: 0x0B20,
                version: 0x0509,
                transport: 1,
                manufacturer: "Microsoft".into(),
                product: "Xbox Wireless Controller".into(),
                serial_number,
                descriptor: descriptors::XBOX_BT.to_vec(),
                features: Vec::new(),
            },
            Emu::XboxBt,
        )),
        OutputKind::DualShock4 | OutputKind::DualSense | OutputKind::SwitchPro => {
            let dev = UsbDevice::new(kind, serial)?;
            let d = &dev.identity.device;
            let text = |i: u8| dev.identity.strings.iter().find(|(n, _)| *n == i).map(|(_, s)| s.clone());
            let identity = HidIdentity {
                serial,
                vendor_id: u16::from_le_bytes([d[8], d[9]]),
                product_id: u16::from_le_bytes([d[10], d[11]]),
                version: u16::from_le_bytes([d[12], d[13]]),
                transport: 0,
                manufacturer: text(1).unwrap_or_default(),
                product: text(2).unwrap_or_else(|| kind.display_name().into()),
                serial_number,
                descriptor: dev.identity.hid_report.clone(),
                // Feature data starts with the report id; the extension serves it as is.
                features: dev.identity.features.clone(),
            };
            Some((identity, Emu::Hid(Box::new(dev))))
        }
    }
}

// ------------------------------------------------------------- CoreHID bridge

extern "C" {
    fn pc_vhid_create(
        descriptor: *const u8,
        descriptor_len: usize,
        vendor_id: u32,
        product_id: u32,
        version: u32,
        transport: u8,
        product: *const c_char,
        manufacturer: *const c_char,
        serial: *const c_char,
        features: *const u8,
        features_len: usize,
    ) -> *mut c_void;
    fn pc_vhid_send(handle: *mut c_void, data: *const u8, len: usize) -> i32;
    fn pc_vhid_poll(handle: *mut c_void, out: *mut u8, capacity: usize, kind: *mut u8, report_id: *mut u8) -> isize;
    fn pc_vhid_destroy(handle: *mut c_void);
}

#[link(name = "Security", kind = "framework")]
extern "C" {
    fn SecTaskCreateFromSelf(allocator: *const c_void) -> *const c_void;
    fn SecTaskCopyValueForEntitlement(
        task: *const c_void,
        entitlement: *const c_void,
        error: *mut c_void,
    ) -> *const c_void;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFStringCreateWithCString(alloc: *const c_void, s: *const c_char, encoding: u32) -> *const c_void;
    fn CFRelease(cf: *const c_void);
}

/// Entitlement CoreHID requires for virtual devices.
pub const ENTITLEMENT: &str = "com.apple.developer.hid.virtual.device";

/// Whether this build may create virtual HID devices (signed with the
/// CoreHID virtual-device entitlement).
pub fn available() -> bool {
    unsafe {
        let task = SecTaskCreateFromSelf(std::ptr::null());
        if task.is_null() {
            return false;
        }
        let name = std::ffi::CString::new(ENTITLEMENT).unwrap();
        let key = CFStringCreateWithCString(std::ptr::null(), name.as_ptr(), 0x0800_0100);
        let value = SecTaskCopyValueForEntitlement(task, key, std::ptr::null_mut());
        let granted = !value.is_null();
        if granted {
            CFRelease(value);
        }
        CFRelease(key);
        CFRelease(task);
        granted
    }
}

/// A CoreHID virtual device handle.
struct Device(*mut c_void);

// The bridge serializes access internally (actor + lock).
unsafe impl Send for Device {}
unsafe impl Sync for Device {}

impl Device {
    fn create(id: &HidIdentity) -> std::io::Result<Self> {
        let cstr = |s: &str| std::ffi::CString::new(s.replace('\0', "")).unwrap_or_default();
        let (product, manufacturer, serial) = (cstr(&id.product), cstr(&id.manufacturer), cstr(&id.serial_number));
        let mut features = Vec::new();
        for (rid, data) in &id.features {
            features.push(*rid);
            features.extend_from_slice(&(data.len() as u16).to_le_bytes());
            features.extend_from_slice(data);
        }
        let handle = unsafe {
            pc_vhid_create(
                id.descriptor.as_ptr(),
                id.descriptor.len(),
                id.vendor_id as u32,
                id.product_id as u32,
                id.version as u32,
                id.transport,
                product.as_ptr(),
                manufacturer.as_ptr(),
                serial.as_ptr(),
                features.as_ptr(),
                features.len(),
            )
        };
        if handle.is_null() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "macOS refused the virtual controller: this build is not signed with the CoreHID \
                 virtual-device entitlement (or macOS is older than 15)",
            ));
        }
        Ok(Self(handle))
    }

    fn send(&self, report: &[u8]) -> std::io::Result<()> {
        match unsafe { pc_vhid_send(self.0, report.as_ptr(), report.len()) } {
            0 => Ok(()),
            _ => Err(std::io::Error::other("CoreHID rejected the report")),
        }
    }

    /// Next host → device report: (kind 1 = output / 2 = feature, report id, data).
    fn poll(&self, buf: &mut [u8]) -> Option<(u8, u8, usize)> {
        let (mut kind, mut id) = (0u8, 0u8);
        let n = unsafe { pc_vhid_poll(self.0, buf.as_mut_ptr(), buf.len(), &mut kind, &mut id) };
        (n >= 0).then_some((kind, id, n as usize))
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        unsafe { pc_vhid_destroy(self.0) };
    }
}

static NEXT_SERIAL: AtomicU32 = AtomicU32::new(1);

struct Shared {
    device: Device,
    emu: Mutex<Emu>,
    last: Mutex<PadState>,
    feedback: Mutex<VecDeque<Feedback>>,
    running: AtomicBool,
}

/// Turns host output (rumble, LEDs, Switch subcommands) into feedback/replies.
fn poller(shared: Arc<Shared>) {
    let mut buf = vec![0u8; MAX_OUTPUT];
    while shared.running.load(Ordering::Acquire) {
        let Some((ty, id, len)) = shared.device.poll(&mut buf) else {
            std::thread::sleep(Duration::from_millis(4));
            continue;
        };
        let mut data = buf[..len].to_vec();
        if id != 0 && data.first() != Some(&id) {
            data.insert(0, id);
        }
        let kind = if ty == 2 { OutKind::SetReport } else { OutKind::Interrupt };
        let out = Output { kind, target: id, data };
        let state = *shared.last.lock().unwrap();
        let (replies, fb) = shared.emu.lock().unwrap().handle_output(&out, &state);
        for r in replies {
            let _ = shared.device.send(&r);
        }
        if !fb.is_empty() {
            let mut q = shared.feedback.lock().unwrap();
            q.extend(fb);
            while q.len() > 64 {
                q.pop_front();
            }
        }
    }
}

/// A controller published through CoreHID.
pub struct MacHidPad {
    kind: OutputKind,
    shared: Arc<Shared>,
    poller: Option<JoinHandle<()>>,
}

impl MacHidPad {
    pub fn create(kind: OutputKind) -> std::io::Result<Self> {
        let serial = (std::process::id() & 0xFFFF) << 16 | (NEXT_SERIAL.fetch_add(1, Ordering::Relaxed) & 0xFFFF);
        let (identity, emu) = identity_for(kind, serial)
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::Unsupported, "no HID identity for this output"))?;
        let device = Device::create(&identity)?;
        let shared = Arc::new(Shared {
            device,
            emu: Mutex::new(emu),
            last: Mutex::new(PadState::default()),
            feedback: Mutex::new(VecDeque::new()),
            running: AtomicBool::new(true),
        });
        let sh = Arc::clone(&shared);
        let poller = std::thread::Builder::new().name("pc-output-corehid".into()).spawn(move || poller(sh))?;
        Ok(Self { kind, shared, poller: Some(poller) })
    }
}

impl VirtualPad for MacHidPad {
    fn kind(&self) -> OutputKind {
        self.kind
    }

    fn submit(&mut self, s: &PadState) -> std::io::Result<()> {
        *self.shared.last.lock().unwrap() = *s;
        let report = self.shared.emu.lock().unwrap().input_report(s);
        match report {
            Some(r) => self.shared.device.send(&r),
            None => Ok(()),
        }
    }

    fn take_feedback(&mut self) -> Option<Feedback> {
        self.shared.feedback.lock().unwrap().pop_front()
    }
}

impl Drop for MacHidPad {
    fn drop(&mut self) {
        self.shared.running.store(false, Ordering::Release);
        if let Some(t) = self.poller.take() {
            let _ = t.join();
        }
    }
}

pub fn create(kind: OutputKind) -> std::io::Result<Box<dyn VirtualPad>> {
    Ok(Box::new(MacHidPad::create(kind)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identities_for_every_output() {
        for kind in [
            OutputKind::XboxOne,
            OutputKind::Xbox360,
            OutputKind::DualSense,
            OutputKind::DualShock4,
            OutputKind::SwitchPro,
        ] {
            let (id, _) = identity_for(kind, 0x1234_0001).unwrap();
            assert!(!id.descriptor.is_empty() && id.vendor_id != 0, "{kind:?}");
            assert!(
                id.features.iter().all(|(rid, d)| d.first() == Some(rid)),
                "{kind:?}: feature data starts with its id"
            );
        }
        assert!(identity_for(OutputKind::Off, 1).is_none());
    }

    #[test]
    fn unsigned_build_cannot_create_devices() {
        // Test binaries are never signed with the CoreHID entitlement.
        assert!(!available());
        assert!(MacHidPad::create(OutputKind::XboxOne).is_err());
    }

    #[test]
    fn xbox_identity_round_trips_reports() {
        let (_, mut emu) = identity_for(OutputKind::XboxOne, 1).unwrap();
        let s = PadState { lt: u16::MAX, buttons: pc_core::Buttons::SOUTH, ..PadState::default() };
        let r = emu.input_report(&s).unwrap();
        assert_eq!(xbox::bt_parse(&r).unwrap().buttons, s.buttons);
        let out = Output { kind: OutKind::Interrupt, target: 3, data: xbox::bt_rumble(255, 0, 0, 0).to_vec() };
        assert_eq!(emu.handle_output(&out, &s).1[0], Feedback::Rumble { strong: 255, weak: 0 });
    }
}
