//! # pearbus-proto
//!
//! Everything PearBus knows about USB, in safe portable Rust:
//!
//! * the user-mode ↔ driver protocol (IOCTL codes, packet layouts);
//! * the *identity* of a virtual device (descriptors, HID report
//!   descriptor, feature reports, vendor replies, Plug and Play ids) and its
//!   wire encoding;
//! * the USB device model: configuration parsing and answers to control
//!   requests.
//!
//! The kernel driver only moves bytes between URBs and this crate, so the
//! device logic is unit-tested on every platform and the driver stays
//! small and generic — new controller types need no driver update.

#![no_std]

extern crate alloc;

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

/// Bumped on incompatible protocol changes.
pub const PROTOCOL_VERSION: u32 = 1;

/// Device interface of the PearBus control device:
/// `{6c5e1e0a-5a3d-4c1b-9f4e-50454152b001}` ("PEAR" in the tail).
pub const INTERFACE_GUID: (u32, u16, u16, [u8; 8]) =
    (0x6c5e_1e0a, 0x5a3d, 0x4c1b, [0x9f, 0x4e, 0x50, 0x45, 0x41, 0x52, 0xb0, 0x01]);

/// Hardware id of the root-enumerated bus device.
pub const BUS_HARDWARE_ID: &str = "Root\\PearBus";

const fn ctl_code(function: u32) -> u32 {
    const FILE_DEVICE_BUS_EXTENDER: u32 = 0x2A;
    const METHOD_BUFFERED: u32 = 0;
    const FILE_READ_WRITE: u32 = 3;
    (FILE_DEVICE_BUS_EXTENDER << 16) | (FILE_READ_WRITE << 14) | (function << 2) | METHOD_BUFFERED
}

/// Out: `u32` protocol version.
pub const IOCTL_VERSION: u32 = ctl_code(0x800);
/// In: [`Identity::encode`] packet. Plugs a device in (owned by this handle).
pub const IOCTL_PLUGIN: u32 = ctl_code(0x801);
/// In: `u32` serial. Unplugs a device.
pub const IOCTL_UNPLUG: u32 = ctl_code(0x802);
/// In: [`SubmitHeader`] + report. Delivers an input report to an IN endpoint.
pub const IOCTL_SUBMIT: u32 = ctl_code(0x803);
/// In: `u32` serial. Out: [`OutputHeader`] + data. Completes when the host
/// sends data to the device (rumble, LEDs, HID output/feature writes).
pub const IOCTL_WAIT_OUTPUT: u32 = ctl_code(0x804);

/// Largest report carried by SUBMIT / WAIT_OUTPUT.
pub const MAX_REPORT: usize = 512;

/// Header of an [`IOCTL_SUBMIT`] packet (followed by `len` bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SubmitHeader {
    pub serial: u32,
    pub endpoint: u8,
    pub len: u16,
}

impl SubmitHeader {
    pub const SIZE: usize = 8;

    pub fn encode(&self, data: &[u8]) -> Vec<u8> {
        let mut v = Vec::with_capacity(Self::SIZE + data.len());
        v.extend_from_slice(&self.serial.to_le_bytes());
        v.push(self.endpoint);
        v.push(0);
        v.extend_from_slice(&(data.len() as u16).to_le_bytes());
        v.extend_from_slice(data);
        v
    }

    pub fn decode(b: &[u8]) -> Option<(Self, &[u8])> {
        let h = b.get(..Self::SIZE)?;
        let len = u16::from_le_bytes([h[6], h[7]]);
        let data = b.get(Self::SIZE..Self::SIZE + len as usize)?;
        Some((Self { serial: u32::from_le_bytes([h[0], h[1], h[2], h[3]]), endpoint: h[4], len }, data))
    }
}

/// Where host → device data came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum OutputKind {
    /// Interrupt/bulk OUT transfer on `endpoint`.
    Interrupt = 1,
    /// HID SET_REPORT (`target` = report id, `report_type` in the high byte of `value`).
    SetReport = 2,
    /// Other host-to-device control request (`data` is prefixed by the 8-byte setup packet).
    Control = 3,
}

/// Header of an [`IOCTL_WAIT_OUTPUT`] reply (followed by `len` bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutputHeader {
    pub serial: u32,
    pub kind: u8,
    /// Endpoint address (interrupt) or report id (SET_REPORT).
    pub target: u8,
    pub len: u16,
}

impl OutputHeader {
    pub const SIZE: usize = 8;

    pub fn write(&self, out: &mut [u8], data: &[u8]) -> usize {
        let n = data.len().min(out.len().saturating_sub(Self::SIZE));
        if out.len() < Self::SIZE {
            return 0;
        }
        out[0..4].copy_from_slice(&self.serial.to_le_bytes());
        out[4] = self.kind;
        out[5] = self.target;
        out[6..8].copy_from_slice(&(n as u16).to_le_bytes());
        out[8..8 + n].copy_from_slice(&data[..n]);
        Self::SIZE + n
    }

    pub fn decode(b: &[u8]) -> Option<(Self, &[u8])> {
        let h = b.get(..Self::SIZE)?;
        let len = u16::from_le_bytes([h[6], h[7]]);
        let data = b.get(Self::SIZE..Self::SIZE + len as usize)?;
        Some((Self { serial: u32::from_le_bytes([h[0], h[1], h[2], h[3]]), kind: h[4], target: h[5], len }, data))
    }
}

/// A host → device message queued for user mode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Output {
    pub kind: OutputKind,
    pub target: u8,
    pub data: Vec<u8>,
}

/// Fixed reply to a vendor/class control-IN request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ControlReply {
    pub request_type: u8,
    pub request: u8,
    pub value: u16,
    pub index: u16,
    pub data: Vec<u8>,
}

/// Everything that defines a virtual USB device.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Identity {
    pub serial: u32,
    /// Standard device descriptor (18 bytes).
    pub device: Vec<u8>,
    /// Full configuration descriptor (with interfaces and endpoints).
    pub config: Vec<u8>,
    /// String descriptors by index (index 0 = language list is implicit).
    pub strings: Vec<(u8, String)>,
    /// HID report descriptor (HID devices only).
    pub hid_report: Vec<u8>,
    /// HID feature reports by id (first byte = report id).
    pub features: Vec<(u8, Vec<u8>)>,
    pub replies: Vec<ControlReply>,
    /// Plug and Play ids (most specific first).
    pub hardware_ids: Vec<String>,
    pub compatible_ids: Vec<String>,
    pub description: String,
}

const MAGIC: [u8; 4] = *b"PBUS";
const TAG_DEVICE: u16 = 1;
const TAG_CONFIG: u16 = 2;
const TAG_STRING: u16 = 3;
const TAG_HID_REPORT: u16 = 4;
const TAG_FEATURE: u16 = 5;
const TAG_REPLY: u16 = 6;
const TAG_HARDWARE_ID: u16 = 7;
const TAG_COMPATIBLE_ID: u16 = 8;
const TAG_DESCRIPTION: u16 = 9;

impl Identity {
    /// Wire form for [`IOCTL_PLUGIN`]: `"PBUS" version serial` then
    /// `tag:u16 len:u16 data` records (little endian).
    pub fn encode(&self) -> Vec<u8> {
        let mut v = Vec::with_capacity(512);
        v.extend_from_slice(&MAGIC);
        v.extend_from_slice(&PROTOCOL_VERSION.to_le_bytes());
        v.extend_from_slice(&self.serial.to_le_bytes());
        let mut rec = |tag: u16, parts: &[&[u8]]| {
            let len: usize = parts.iter().map(|p| p.len()).sum();
            v.extend_from_slice(&tag.to_le_bytes());
            v.extend_from_slice(&(len as u16).to_le_bytes());
            for p in parts {
                v.extend_from_slice(p);
            }
        };
        rec(TAG_DEVICE, &[&self.device]);
        rec(TAG_CONFIG, &[&self.config]);
        for (i, s) in &self.strings {
            rec(TAG_STRING, &[&[*i], s.as_bytes()]);
        }
        if !self.hid_report.is_empty() {
            rec(TAG_HID_REPORT, &[&self.hid_report]);
        }
        for (id, d) in &self.features {
            rec(TAG_FEATURE, &[&[*id], d]);
        }
        for r in &self.replies {
            rec(TAG_REPLY, &[&[r.request_type, r.request], &r.value.to_le_bytes(), &r.index.to_le_bytes(), &r.data]);
        }
        for h in &self.hardware_ids {
            rec(TAG_HARDWARE_ID, &[h.as_bytes()]);
        }
        for c in &self.compatible_ids {
            rec(TAG_COMPATIBLE_ID, &[c.as_bytes()]);
        }
        rec(TAG_DESCRIPTION, &[self.description.as_bytes()]);
        v
    }

    /// Parse and validate a [`IOCTL_PLUGIN`] packet (untrusted input).
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.get(..4)? != MAGIC || u32::from_le_bytes(b.get(4..8)?.try_into().ok()?) != PROTOCOL_VERSION {
            return None;
        }
        let mut id = Identity { serial: u32::from_le_bytes(b.get(8..12)?.try_into().ok()?), ..Identity::default() };
        let text = |d: &[u8]| core::str::from_utf8(d).ok().map(String::from);
        let mut p = 12;
        while p < b.len() {
            let tag = u16::from_le_bytes(b.get(p..p + 2)?.try_into().ok()?);
            let len = u16::from_le_bytes(b.get(p + 2..p + 4)?.try_into().ok()?) as usize;
            let d = b.get(p + 4..p + 4 + len)?;
            p += 4 + len;
            match tag {
                TAG_DEVICE => id.device = d.to_vec(),
                TAG_CONFIG => id.config = d.to_vec(),
                TAG_STRING => id.strings.push((*d.first()?, text(&d[1..])?)),
                TAG_HID_REPORT => id.hid_report = d.to_vec(),
                TAG_FEATURE => id.features.push((*d.first()?, d[1..].to_vec())),
                TAG_REPLY => {
                    let h = d.get(..6)?;
                    id.replies.push(ControlReply {
                        request_type: h[0],
                        request: h[1],
                        value: u16::from_le_bytes([h[2], h[3]]),
                        index: u16::from_le_bytes([h[4], h[5]]),
                        data: d[6..].to_vec(),
                    });
                }
                TAG_HARDWARE_ID => id.hardware_ids.push(text(d)?),
                TAG_COMPATIBLE_ID => id.compatible_ids.push(text(d)?),
                TAG_DESCRIPTION => id.description = text(d)?,
                _ => {} // newer optional records
            }
        }
        // Minimal sanity: a device descriptor, a configuration and an id.
        let ok = id.device.len() == 18
            && id.device[1] == 1
            && id.config.len() >= 9
            && id.config[1] == 2
            && !id.hardware_ids.is_empty()
            && !interfaces(&id.config).is_empty();
        ok.then_some(id)
    }
}

/// One endpoint of an interface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Endpoint {
    pub address: u8,
    pub attributes: u8,
    pub max_packet: u16,
    pub interval: u8,
}

impl Endpoint {
    pub fn is_in(&self) -> bool {
        self.address & 0x80 != 0
    }
}

/// One interface (alternate setting) of the configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Interface {
    pub number: u8,
    pub alternate: u8,
    pub class: u8,
    pub subclass: u8,
    pub protocol: u8,
    pub endpoints: Vec<Endpoint>,
}

/// Interfaces and endpoints of a configuration descriptor.
pub fn interfaces(config: &[u8]) -> Vec<Interface> {
    let mut out: Vec<Interface> = Vec::new();
    let mut p = 0;
    while p + 2 <= config.len() {
        let len = config[p] as usize;
        if len < 2 || p + len > config.len() {
            break;
        }
        let d = &config[p..p + len];
        match d[1] {
            4 if len >= 9 => out.push(Interface {
                number: d[2],
                alternate: d[3],
                class: d[5],
                subclass: d[6],
                protocol: d[7],
                endpoints: Vec::new(),
            }),
            5 if len >= 7 => {
                if let Some(i) = out.last_mut() {
                    i.endpoints.push(Endpoint {
                        address: d[2],
                        attributes: d[3],
                        max_packet: u16::from_le_bytes([d[4], d[5]]),
                        interval: d[6],
                    });
                }
            }
            _ => {}
        }
        p += len;
    }
    out
}

/// The class-specific HID descriptor (type 0x21) of interface `number`.
fn hid_descriptor(config: &[u8], number: u16) -> Option<Vec<u8>> {
    let mut p = 0;
    let mut current = None;
    while p + 2 <= config.len() {
        let len = config[p] as usize;
        if len < 2 || p + len > config.len() {
            break;
        }
        match config[p + 1] {
            4 => current = config.get(p + 2).map(|n| *n as u16),
            0x21 if current == Some(number) => return Some(config[p..p + len].to_vec()),
            _ => {}
        }
        p += len;
    }
    None
}

/// USB setup packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Setup {
    pub request_type: u8,
    pub request: u8,
    pub value: u16,
    pub index: u16,
    pub length: u16,
}

impl Setup {
    pub fn from_bytes(b: [u8; 8]) -> Self {
        Self {
            request_type: b[0],
            request: b[1],
            value: u16::from_le_bytes([b[2], b[3]]),
            index: u16::from_le_bytes([b[4], b[5]]),
            length: u16::from_le_bytes([b[6], b[7]]),
        }
    }

    pub fn to_bytes(self) -> [u8; 8] {
        let v = self.value.to_le_bytes();
        let i = self.index.to_le_bytes();
        let l = self.length.to_le_bytes();
        [self.request_type, self.request, v[0], v[1], i[0], i[1], l[0], l[1]]
    }

    pub fn is_in(&self) -> bool {
        self.request_type & 0x80 != 0
    }
}

/// Outcome of a control request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ControlResult {
    /// Data stage for an IN request (truncate to `wLength`).
    Data(Vec<u8>),
    /// Status-only success.
    Ack,
    /// Host sent data that user mode must see; acknowledge the transfer.
    Output(Output),
    /// Unsupported: STALL.
    Stall,
}

/// Answer a control request on endpoint 0. `data` is the OUT data stage.
pub fn control(id: &Identity, s: Setup, data: &[u8]) -> ControlResult {
    use ControlResult::*;
    let kind = (s.request_type >> 5) & 3;
    let recipient = s.request_type & 0x1F;
    let truncate = |mut v: Vec<u8>| {
        v.truncate(s.length as usize);
        Data(v)
    };
    if kind == 0 {
        return match (s.request, s.is_in()) {
            (6, true) => {
                let (ty, idx) = ((s.value >> 8) as u8, s.value as u8);
                match ty {
                    1 => truncate(id.device.clone()),
                    2 => truncate(id.config.clone()),
                    3 if idx == 0 => truncate(vec![4, 3, 0x09, 0x04]),
                    3 => match id.strings.iter().find(|(i, _)| *i == idx) {
                        Some((_, text)) => {
                            let mut v = vec![0, 3];
                            for u in text.encode_utf16().take(126) {
                                v.extend_from_slice(&u.to_le_bytes());
                            }
                            v[0] = v.len() as u8;
                            truncate(v)
                        }
                        None => Stall,
                    },
                    0x21 if recipient == 1 => hid_descriptor(&id.config, s.index).map_or(Stall, truncate),
                    0x22 if recipient == 1 && !id.hid_report.is_empty() => truncate(id.hid_report.clone()),
                    _ => Stall,
                }
            }
            (0, true) => truncate(vec![0, 0]),  // GET_STATUS
            (8, true) => truncate(vec![1]),     // GET_CONFIGURATION
            (10, true) => truncate(vec![0]),    // GET_INTERFACE
            (1 | 3 | 5 | 9 | 11, false) => Ack, // CLEAR/SET_FEATURE, SET_ADDRESS/CONFIGURATION/INTERFACE
            _ => Stall,
        };
    }
    // HID class requests on an interface.
    if kind == 1 && recipient == 1 && !id.hid_report.is_empty() {
        let (report_type, report_id) = ((s.value >> 8) as u8, s.value as u8);
        match (s.request, s.is_in()) {
            (0x01, true) => {
                // GET_REPORT
                return match (report_type, id.features.iter().find(|(i, _)| *i == report_id)) {
                    (3, Some((_, d))) => truncate(d.clone()),
                    (3, None) => Stall,
                    _ => truncate(vec![report_id]),
                };
            }
            (0x02, true) => return truncate(vec![0]), // GET_IDLE
            (0x03, true) => return truncate(vec![1]), // GET_PROTOCOL (report)
            (0x09, false) => {
                // SET_REPORT: forward outputs and feature writes to user mode.
                let mut d = data.to_vec();
                if d.first() != Some(&report_id) && report_id != 0 {
                    d.insert(0, report_id);
                }
                return Output(crate::Output { kind: OutputKind::SetReport, target: report_id, data: d });
            }
            (0x0A | 0x0B, false) => return Ack, // SET_IDLE, SET_PROTOCOL
            _ => {}
        }
    }
    let reply = id.replies.iter().find(|r| {
        r.request_type == s.request_type && r.request == s.request && r.value == s.value && r.index == s.index
    });
    match (reply, s.is_in()) {
        (Some(r), true) => truncate(r.data.clone()),
        (None, true) => Data(Vec::new()),
        (_, false) => {
            let mut d = Vec::with_capacity(8 + data.len());
            d.extend_from_slice(&s.to_bytes());
            d.extend_from_slice(data);
            Output(crate::Output { kind: OutputKind::Control, target: 0, data: d })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;

    fn hid_identity() -> Identity {
        Identity {
            serial: 7,
            device: vec![18, 1, 0, 2, 0, 0, 0, 64, 0x4C, 0x05, 0xE6, 0x0C, 0, 1, 1, 2, 0, 1],
            config: vec![
                9, 2, 41, 0, 1, 1, 0, 0xC0, 250, // config
                9, 4, 3, 0, 2, 3, 0, 0, 0, // interface 3, HID
                9, 0x21, 0x11, 1, 0, 1, 0x22, 5, 0, // HID descriptor
                7, 5, 0x84, 3, 64, 0, 4, // EP 4 IN
                7, 5, 0x03, 3, 64, 0, 4, // EP 3 OUT
            ],
            strings: vec![(2, "DualSense".to_string())],
            hid_report: vec![0x05, 0x01, 0x09, 0x05, 0xC0],
            features: vec![(5, vec![5, 1, 2, 3])],
            replies: vec![ControlReply { request_type: 0xC1, request: 1, value: 0x100, index: 0, data: vec![9; 20] }],
            hardware_ids: vec!["USB\\VID_054C&PID_0CE6".to_string()],
            compatible_ids: vec!["USB\\Class_03".to_string()],
            description: "DualSense".to_string(),
        }
    }

    fn setup(rt: u8, req: u8, value: u16, index: u16, length: u16) -> Setup {
        Setup { request_type: rt, request: req, value, index, length }
    }

    #[test]
    fn identity_round_trip_and_validation() {
        let id = hid_identity();
        let bytes = id.encode();
        assert_eq!(Identity::decode(&bytes).unwrap(), id);
        assert!(Identity::decode(&bytes[..bytes.len() - 3]).is_none(), "truncated");
        let mut bad = id.clone();
        bad.device.pop();
        assert!(Identity::decode(&bad.encode()).is_none());
    }

    #[test]
    fn parses_interfaces() {
        let i = interfaces(&hid_identity().config);
        assert_eq!(i.len(), 1);
        assert_eq!((i[0].number, i[0].class), (3, 3));
        assert_eq!(i[0].endpoints.len(), 2);
        assert!(i[0].endpoints[0].is_in() && !i[0].endpoints[1].is_in());
    }

    #[test]
    fn standard_requests() {
        let id = hid_identity();
        assert_eq!(control(&id, setup(0x80, 6, 0x0100, 0, 8), &[]), ControlResult::Data(id.device[..8].to_vec()));
        assert_eq!(control(&id, setup(0x80, 6, 0x0200, 0, 255), &[]), ControlResult::Data(id.config.clone()));
        let ControlResult::Data(s) = control(&id, setup(0x80, 6, 0x0302, 0x409, 255), &[]) else { panic!() };
        assert_eq!((s[0] as usize, s[1], s[2]), (s.len(), 3, b'D'));
        assert_eq!(control(&id, setup(0x80, 6, 0x0309, 0, 255), &[]), ControlResult::Stall);
        assert_eq!(control(&id, setup(0x00, 9, 1, 0, 0), &[]), ControlResult::Ack);
    }

    #[test]
    fn hid_requests() {
        let id = hid_identity();
        assert_eq!(control(&id, setup(0x81, 6, 0x2200, 3, 512), &[]), ControlResult::Data(id.hid_report.clone()));
        let ControlResult::Data(h) = control(&id, setup(0x81, 6, 0x2100, 3, 9), &[]) else { panic!() };
        assert_eq!(h[1], 0x21);
        assert_eq!(control(&id, setup(0xA1, 1, 0x0305, 3, 64), &[]), ControlResult::Data(vec![5, 1, 2, 3]));
        assert_eq!(control(&id, setup(0xA1, 1, 0x03FF, 3, 64), &[]), ControlResult::Stall);
        assert_eq!(control(&id, setup(0x21, 0x0A, 0, 3, 0), &[]), ControlResult::Ack);
        assert_eq!(
            control(&id, setup(0x21, 9, 0x0202, 3, 3), &[0x02, 1, 2]),
            ControlResult::Output(Output { kind: OutputKind::SetReport, target: 2, data: vec![2, 1, 2] })
        );
    }

    #[test]
    fn vendor_requests() {
        let id = hid_identity();
        assert_eq!(control(&id, setup(0xC1, 1, 0x100, 0, 20), &[]), ControlResult::Data(vec![9; 20]));
        assert_eq!(control(&id, setup(0xC1, 7, 0, 0, 4), &[]), ControlResult::Data(Vec::new()));
        let ControlResult::Output(o) = control(&id, setup(0x41, 3, 1, 2, 1), &[0xAA]) else { panic!() };
        assert_eq!((o.kind, o.data.len(), o.data[8]), (OutputKind::Control, 9, 0xAA));
    }

    #[test]
    fn packets() {
        let s = SubmitHeader { serial: 3, endpoint: 0x81, len: 0 }.encode(&[1, 2, 3]);
        let (h, d) = SubmitHeader::decode(&s).unwrap();
        assert_eq!((h.serial, h.endpoint, h.len, d), (3, 0x81, 3, &[1u8, 2, 3][..]));
        let mut buf = [0u8; 16];
        let n = OutputHeader { serial: 9, kind: 1, target: 2, len: 0 }.write(&mut buf, &[7; 20]);
        assert_eq!(n, 16);
        let (h, d) = OutputHeader::decode(&buf[..n]).unwrap();
        assert_eq!((h.serial, h.len, d.len()), (9, 8, 8));
        assert_eq!(IOCTL_PLUGIN, 0x002A_E004);
    }
}
