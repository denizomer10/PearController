//! macOS virtual controllers through the PearHID DriverKit extension.
//!
//! The extension (`drivers/pearhid-macos`, C++ as DriverKit requires) is a
//! thin, generic virtual-HID host: PearController sends each device's
//! identity (vendor/product ids, names, HID report descriptor, feature
//! reports), then input reports; host output (rumble, LEDs, feature writes)
//! is polled back. All controller behaviour stays here in Rust:
//!
//! * DualSense, DualShock 4, Switch Pro — the same HID emulation as the
//!   PearBus USB identities ([`crate::usb::UsbDevice`]);
//! * Xbox One / Xbox 360 — an Xbox Wireless Controller over Bluetooth HID
//!   (the identity macOS games and SDL know).
//!
//! Devices belong to the connection that created them, so they disappear
//! when PearController exits.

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

pub const PROTOCOL_VERSION: u32 = 1;
const SEL_VERSION: u32 = 0;
const SEL_CREATE: u32 = 1;
const SEL_DESTROY: u32 = 2;
const SEL_SEND: u32 = 3;
const SEL_POLL: u32 = 4;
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

impl HidIdentity {
    /// Wire form understood by `PearHIDParseIdentity` (see `PearHIDShared.h`).
    pub fn encode(&self) -> Vec<u8> {
        let mut v = Vec::with_capacity(64 + self.descriptor.len());
        v.extend_from_slice(b"PHID");
        v.extend_from_slice(&PROTOCOL_VERSION.to_le_bytes());
        v.extend_from_slice(&self.serial.to_le_bytes());
        v.extend_from_slice(&self.vendor_id.to_le_bytes());
        v.extend_from_slice(&self.product_id.to_le_bytes());
        v.extend_from_slice(&self.version.to_le_bytes());
        v.push(self.transport);
        v.push(0); // country code
        v.extend_from_slice(&(self.descriptor.len() as u16).to_le_bytes());
        let features: Vec<_> = self.features.iter().take(16).collect();
        v.extend_from_slice(&(features.len() as u16).to_le_bytes());
        for s in [&self.manufacturer, &self.product, &self.serial_number] {
            let b = &s.as_bytes()[..s.len().min(60)];
            v.push(b.len() as u8);
            v.extend_from_slice(b);
        }
        v.extend_from_slice(&self.descriptor);
        for (id, data) in features {
            v.push(*id);
            v.extend_from_slice(&(data.len() as u16).to_le_bytes());
            v.extend_from_slice(data);
        }
        v
    }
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

// ------------------------------------------------------------------- IOKit

type KernReturn = i32;
type MachPort = u32;

#[link(name = "IOKit", kind = "framework")]
extern "C" {
    fn IOServiceNameMatching(name: *const c_char) -> *mut c_void;
    fn IOServiceGetMatchingService(main_port: MachPort, matching: *mut c_void) -> u32;
    fn IOServiceOpen(service: u32, task: MachPort, kind: u32, connect: *mut u32) -> KernReturn;
    fn IOServiceClose(connect: u32) -> KernReturn;
    fn IOObjectRelease(object: u32) -> KernReturn;
    #[allow(clippy::too_many_arguments)]
    fn IOConnectCallMethod(
        connection: u32,
        selector: u32,
        input: *const u64,
        input_count: u32,
        input_struct: *const c_void,
        input_struct_size: usize,
        output: *mut u64,
        output_count: *mut u32,
        output_struct: *mut c_void,
        output_struct_size: *mut usize,
    ) -> KernReturn;
}

extern "C" {
    static mach_task_self_: MachPort;
}

fn kr_error(what: &str, kr: KernReturn) -> std::io::Error {
    std::io::Error::other(format!("{what} failed (IOKit {kr:#x})"))
}

/// One user-client connection to the PearHID extension.
struct Connection(u32);

impl Connection {
    fn open() -> std::io::Result<Self> {
        unsafe {
            let service = IOServiceGetMatchingService(0, IOServiceNameMatching(c"PearHIDDriver".as_ptr()));
            if service == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "PearController driver extension is not installed",
                ));
            }
            let mut connect = 0u32;
            let kr = IOServiceOpen(service, mach_task_self_, 0, &mut connect);
            IOObjectRelease(service);
            if kr != 0 {
                return Err(kr_error("opening the driver extension", kr));
            }
            Ok(Self(connect))
        }
    }

    fn call(
        &self,
        selector: u32,
        scalars: &[u64],
        input: &[u8],
        output: Option<&mut [u8]>,
    ) -> Result<usize, KernReturn> {
        let mut scalar_out = [0u64; 1];
        let mut scalar_count = if selector == SEL_VERSION { 1u32 } else { 0 };
        let (out_ptr, mut out_len) = match output {
            Some(b) => (b.as_mut_ptr().cast::<c_void>(), b.len()),
            None => (std::ptr::null_mut(), 0),
        };
        let kr = unsafe {
            IOConnectCallMethod(
                self.0,
                selector,
                scalars.as_ptr(),
                scalars.len() as u32,
                input.as_ptr().cast(),
                input.len(),
                scalar_out.as_mut_ptr(),
                &mut scalar_count,
                out_ptr,
                &mut out_len,
            )
        };
        if kr != 0 {
            return Err(kr);
        }
        Ok(if selector == SEL_VERSION { scalar_out[0] as usize } else { out_len })
    }

    fn version(&self) -> Option<u32> {
        self.call(SEL_VERSION, &[], &[], None).ok().map(|v| v as u32)
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        unsafe { IOServiceClose(self.0) };
    }
}

/// Whether the extension is running and speaks our protocol.
pub fn available() -> bool {
    Connection::open().ok().and_then(|c| c.version()) == Some(PROTOCOL_VERSION)
}

static NEXT_SERIAL: AtomicU32 = AtomicU32::new(1);

struct Shared {
    conn: Connection,
    serial: u32,
    emu: Mutex<Emu>,
    last: Mutex<PadState>,
    feedback: Mutex<VecDeque<Feedback>>,
    running: AtomicBool,
}

impl Shared {
    fn send(&self, report: &[u8]) -> std::io::Result<()> {
        let mut packet = Vec::with_capacity(4 + report.len());
        packet.extend_from_slice(&self.serial.to_le_bytes());
        packet.extend_from_slice(report);
        self.conn.call(SEL_SEND, &[], &packet, None).map(|_| ()).map_err(|kr| kr_error("sending a report", kr))
    }
}

/// Picks up host output (rumble, LEDs, Switch subcommands) every few ms.
fn poller(shared: Arc<Shared>) {
    let mut buf = vec![0u8; 8 + MAX_OUTPUT];
    while shared.running.load(Ordering::Acquire) {
        let Ok(n) = shared.conn.call(SEL_POLL, &[], &[], Some(&mut buf)) else { break };
        let serial = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
        if n < 8 || serial != shared.serial {
            std::thread::sleep(Duration::from_millis(4));
            continue;
        }
        let (ty, id) = (buf[4], buf[5]);
        let len = (u16::from_le_bytes([buf[6], buf[7]]) as usize).min(n - 8);
        let mut data = buf[8..8 + len].to_vec();
        if id != 0 && data.first() != Some(&id) {
            data.insert(0, id);
        }
        // IOHIDReportType: 1 = output, 2 = feature.
        let kind = if ty == 2 { OutKind::SetReport } else { OutKind::Interrupt };
        let out = Output { kind, target: id, data };
        let state = *shared.last.lock().unwrap();
        let (replies, fb) = shared.emu.lock().unwrap().handle_output(&out, &state);
        for r in replies {
            let _ = shared.send(&r);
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

/// A controller published by the PearHID extension.
pub struct MacHidPad {
    kind: OutputKind,
    shared: Arc<Shared>,
    poller: Option<JoinHandle<()>>,
}

impl MacHidPad {
    pub fn create(kind: OutputKind) -> std::io::Result<Self> {
        let conn = Connection::open()?;
        match conn.version() {
            Some(PROTOCOL_VERSION) => {}
            v => {
                return Err(std::io::Error::other(format!(
                    "driver extension protocol {v:?}, PearController needs {PROTOCOL_VERSION} — update the extension"
                )))
            }
        }
        let serial = (std::process::id() & 0xFFFF) << 16 | (NEXT_SERIAL.fetch_add(1, Ordering::Relaxed) & 0xFFFF);
        let (identity, emu) = identity_for(kind, serial)
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::Unsupported, "no HID identity for this output"))?;
        conn.call(SEL_CREATE, &[], &identity.encode(), None)
            .map_err(|kr| kr_error("creating the virtual controller", kr))?;
        let shared = Arc::new(Shared {
            conn,
            serial,
            emu: Mutex::new(emu),
            last: Mutex::new(PadState::default()),
            feedback: Mutex::new(VecDeque::new()),
            running: AtomicBool::new(true),
        });
        let sh = Arc::clone(&shared);
        let poller = std::thread::Builder::new().name("pc-output-pearhid".into()).spawn(move || poller(sh))?;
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
            Some(r) => self.shared.send(&r),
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
        let _ = self.shared.conn.call(SEL_DESTROY, &[self.shared.serial as u64], &[], None);
    }
}

pub fn create(kind: OutputKind) -> std::io::Result<Box<dyn VirtualPad>> {
    Ok(Box::new(MacHidPad::create(kind)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identities_encode_for_the_extension() {
        for kind in [
            OutputKind::XboxOne,
            OutputKind::Xbox360,
            OutputKind::DualSense,
            OutputKind::DualShock4,
            OutputKind::SwitchPro,
        ] {
            let (id, _) = identity_for(kind, 0x1234_0001).unwrap();
            let b = id.encode();
            assert_eq!(&b[..4], b"PHID");
            assert_eq!(u32::from_le_bytes(b[8..12].try_into().unwrap()), 0x1234_0001);
            assert_eq!(u16::from_le_bytes([b[20], b[21]]) as usize, id.descriptor.len());
            assert!(!id.descriptor.is_empty() && id.features.len() <= 16, "{kind:?}");
            // Strings, descriptor and features account for the whole packet.
            let strings: usize = [&id.manufacturer, &id.product, &id.serial_number].iter().map(|s| 1 + s.len()).sum();
            let features: usize = id.features.iter().map(|(_, d)| 3 + d.len()).sum();
            assert_eq!(b.len(), 24 + strings + id.descriptor.len() + features, "{kind:?}");
        }
        assert!(identity_for(OutputKind::Off, 1).is_none());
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
