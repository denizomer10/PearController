//! Virtual USB controllers as PearBus presents them on Windows: their USB
//! identity (descriptors, Plug and Play ids) and the report emulation that
//! turns pad states into input reports and host output into feedback.
//!
//! Everything here is platform-independent and unit-tested; the Windows
//! client ([`crate::pearbus`]) only moves these bytes to the driver.
//!
//! * **Xbox 360** — the wired controller's real XUSB descriptors, so
//!   Windows binds `xusb22.sys` and games see it through XInput.
//! * **Xbox One** — the same XUSB protocol with the Xbox One S identity
//!   (`045E:02EA`) but without that USB hardware id, so the inbox GIP driver
//!   does not claim it; XInput reports an Xbox One controller.
//! * **DualShock 4 / DualSense / Switch Pro** — USB HID with the real report
//!   descriptors and feature reports; `hidusb` + the HID class driver bind.

use pc_core::io::Feedback;
use pc_core::{OutputKind, PadState};
use pc_protocols::descriptors;
use pc_protocols::nintendo::pro_emu::SwitchProEmu;
use pc_protocols::sony::{self, SonyEncoder, SonyModel};
use pc_protocols::xbox;
use pearbus_proto::{ControlReply, Identity, Output, OutputKind as OutKind};

/// Xbox 360 wired controller configuration (4 interfaces, 153 bytes).
const XUSB_CONFIG: [u8; 153] = [
    0x09, 0x02, 0x99, 0x00, 0x04, 0x01, 0x00, 0xA0, 0xFA, // configuration
    0x09, 0x04, 0x00, 0x00, 0x02, 0xFF, 0x5D, 0x01, 0x00, // interface 0: gamepad
    0x11, 0x21, 0x00, 0x01, 0x01, 0x25, 0x81, 0x14, 0x00, 0x00, 0x00, 0x00, 0x13, 0x01, 0x08, 0x00, 0x00, 0x07, 0x05,
    0x81, 0x03, 0x20, 0x00, 0x04, // EP1 IN
    0x07, 0x05, 0x01, 0x03, 0x20, 0x00, 0x08, // EP1 OUT
    0x09, 0x04, 0x01, 0x00, 0x04, 0xFF, 0x5D, 0x03, 0x00, // interface 1: headset
    0x1B, 0x21, 0x00, 0x01, 0x01, 0x01, 0x82, 0x40, 0x01, 0x02, 0x20, 0x16, 0x83, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x16, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, //
    0x07, 0x05, 0x82, 0x03, 0x20, 0x00, 0x02, //
    0x07, 0x05, 0x02, 0x03, 0x20, 0x00, 0x04, //
    0x07, 0x05, 0x83, 0x03, 0x20, 0x00, 0x40, //
    0x07, 0x05, 0x03, 0x03, 0x20, 0x00, 0x10, //
    0x09, 0x04, 0x02, 0x00, 0x01, 0xFF, 0x5D, 0x02, 0x00, // interface 2: plug-in module
    0x09, 0x21, 0x00, 0x01, 0x01, 0x22, 0x84, 0x07, 0x00, //
    0x07, 0x05, 0x84, 0x03, 0x20, 0x00, 0x10, //
    0x09, 0x04, 0x03, 0x00, 0x00, 0xFF, 0xFD, 0x13, 0x04, // interface 3: security
    0x06, 0x41, 0x00, 0x01, 0x01, 0x03,
];

/// XInput capabilities (`XUSB GET_CAPABILITIES`): all buttons, 8-bit
/// triggers, 16-bit sticks; and the rumble capability report.
const XUSB_CAPS: [u8; 20] =
    [0x00, 0x14, 0xFF, 0xF7, 0xFF, 0xFF, 0xC0, 0xFF, 0xC0, 0xFF, 0xC0, 0xFF, 0xC0, 0xFF, 0, 0, 0, 0, 0, 0];
const XUSB_RUMBLE_CAPS: [u8; 8] = [0x00, 0x08, 0x00, 0xFF, 0xFF, 0x00, 0x00, 0x00];

const HID_COMPATIBLE: [&str; 3] = ["USB\\Class_03&SubClass_00&Prot_00", "USB\\Class_03&SubClass_00", "USB\\Class_03"];
const XUSB_COMPATIBLE: [&str; 4] =
    ["USB\\MS_COMP_XUSB10", "USB\\Class_FF&SubClass_5D&Prot_01", "USB\\Class_FF&SubClass_5D", "USB\\Class_FF"];

fn device_descriptor(class: u8, max_packet0: u8, vid: u16, pid: u16, bcd: u16, serial: bool) -> Vec<u8> {
    let (v, p, b) = (vid.to_le_bytes(), pid.to_le_bytes(), bcd.to_le_bytes());
    let sub = if class == 0xFF { 0xFF } else { 0 };
    vec![
        18,
        1,
        0x00,
        0x02,
        class,
        sub,
        sub,
        max_packet0,
        v[0],
        v[1],
        p[0],
        p[1],
        b[0],
        b[1],
        1,
        2,
        if serial { 3 } else { 0 },
        1,
    ]
}

/// One-interface HID configuration with interrupt IN and OUT endpoints.
fn hid_config(report_len: usize, ep_in: u8, ep_out: u8, interval: u8) -> Vec<u8> {
    let rl = (report_len as u16).to_le_bytes();
    let mut c = vec![
        9, 2, 0, 0, 1, 1, 0, 0xC0, 250, // configuration (length patched below)
        9, 4, 0, 0, 2, 3, 0, 0, 0, // interface 0: HID
        9, 0x21, 0x11, 0x01, 0, 1, 0x22, rl[0], rl[1], // HID 1.11
        7, 5, ep_in, 3, 64, 0, interval, // interrupt IN
        7, 5, ep_out, 3, 64, 0, interval, // interrupt OUT
    ];
    let total = (c.len() as u16).to_le_bytes();
    c[2] = total[0];
    c[3] = total[1];
    c
}

fn ids(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_string()).collect()
}

enum Emu {
    Xusb,
    Sony { model: SonyModel, encoder: SonyEncoder },
    Switch(SwitchProEmu),
}

/// A virtual USB controller: identity plus report emulation.
pub struct UsbDevice {
    pub kind: OutputKind,
    pub identity: Identity,
    /// Endpoint that carries input reports.
    pub in_endpoint: u8,
    emu: Emu,
}

impl UsbDevice {
    /// The device for `kind`; `serial` must be unique among plugged devices.
    pub fn new(kind: OutputKind, serial: u32) -> Option<Self> {
        let mac = [0x50, 0x43, 0x00, (serial >> 16) as u8, (serial >> 8) as u8, serial as u8];
        let serial_text = format!("PC{serial:08X}");
        let (identity, in_endpoint, emu) = match kind {
            OutputKind::Off => return None,
            OutputKind::Xbox360 | OutputKind::XboxOne => {
                let (vid, pid) = kind.usb_ids()?;
                let bcd = if kind == OutputKind::Xbox360 { 0x0114 } else { 0x0408 };
                let hardware_ids = if kind == OutputKind::Xbox360 {
                    vec![
                        format!("USB\\VID_{vid:04X}&PID_{pid:04X}&REV_{bcd:04X}"),
                        format!("USB\\VID_{vid:04X}&PID_{pid:04X}"),
                    ]
                } else {
                    // Not USB\VID_045E&PID_02EA: that id belongs to the GIP driver.
                    vec!["PearBus\\XUSB_XboxOne".to_string()]
                };
                let identity = Identity {
                    serial,
                    device: device_descriptor(0xFF, 8, vid, pid, bcd, true),
                    config: XUSB_CONFIG.to_vec(),
                    strings: vec![(1, "©Microsoft Corporation".into()), (2, "Controller".into()), (3, serial_text)],
                    replies: vec![
                        ControlReply {
                            request_type: 0xC1,
                            request: 0x01,
                            value: 0x0100,
                            index: 0,
                            data: XUSB_CAPS.to_vec(),
                        },
                        ControlReply {
                            request_type: 0xC1,
                            request: 0x01,
                            value: 0x0000,
                            index: 0,
                            data: XUSB_RUMBLE_CAPS.to_vec(),
                        },
                    ],
                    hardware_ids,
                    compatible_ids: ids(&XUSB_COMPATIBLE),
                    description: kind.display_name().into(),
                    ..Identity::default()
                };
                (identity, 0x81, Emu::Xusb)
            }
            OutputKind::DualShock4 | OutputKind::DualSense => {
                let model = if kind == OutputKind::DualSense { SonyModel::DualSense } else { SonyModel::DualShock4 };
                let (vid, pid) = kind.usb_ids()?;
                let report =
                    if model == SonyModel::DualSense { descriptors::DUALSENSE } else { descriptors::DUALSHOCK4 };
                let features =
                    (0..=255u8).filter_map(|id| sony::feature_report(model, id, mac).map(|d| (id, d))).collect();
                let product =
                    if model == SonyModel::DualSense { "DualSense Wireless Controller" } else { "Wireless Controller" };
                let identity = Identity {
                    serial,
                    device: device_descriptor(0, 64, vid, pid, 0x0100, false),
                    config: hid_config(report.len(), 0x84, 0x03, 4),
                    strings: vec![(1, "Sony Interactive Entertainment".into()), (2, product.into())],
                    hid_report: report.to_vec(),
                    features,
                    hardware_ids: vec![
                        format!("USB\\VID_{vid:04X}&PID_{pid:04X}&REV_0100"),
                        format!("USB\\VID_{vid:04X}&PID_{pid:04X}"),
                    ],
                    compatible_ids: ids(&HID_COMPATIBLE),
                    description: kind.display_name().into(),
                    ..Identity::default()
                };
                (identity, 0x84, Emu::Sony { model, encoder: SonyEncoder::default() })
            }
            OutputKind::SwitchPro => {
                let (vid, pid) = kind.usb_ids()?;
                let identity = Identity {
                    serial,
                    device: device_descriptor(0, 64, vid, pid, 0x0200, true),
                    config: hid_config(descriptors::SWITCH_PRO.len(), 0x81, 0x01, 8),
                    strings: vec![(1, "Nintendo Co., Ltd.".into()), (2, "Pro Controller".into()), (3, serial_text)],
                    hid_report: descriptors::SWITCH_PRO.to_vec(),
                    hardware_ids: vec![
                        format!("USB\\VID_{vid:04X}&PID_{pid:04X}&REV_0200"),
                        format!("USB\\VID_{vid:04X}&PID_{pid:04X}"),
                    ],
                    compatible_ids: ids(&HID_COMPATIBLE),
                    description: kind.display_name().into(),
                    ..Identity::default()
                };
                (identity, 0x81, Emu::Switch(SwitchProEmu::new(mac)))
            }
        };
        Some(Self { kind, identity, in_endpoint, emu })
    }

    /// Input report for `s` (`None` while the host has not enabled streaming).
    pub fn input_report(&mut self, s: &PadState) -> Option<Vec<u8>> {
        match &mut self.emu {
            Emu::Xusb => Some(xbox::x360_encode(s).to_vec()),
            Emu::Sony { model: SonyModel::DualSense, encoder } => Some(encoder.dualsense_usb(s).to_vec()),
            Emu::Sony { encoder, .. } => Some(encoder.ds4_usb(s).to_vec()),
            Emu::Switch(emu) => emu.streaming.then(|| emu.input_report(s).to_vec()),
        }
    }

    /// Host output: replies to send as input reports, and feedback for the pad.
    pub fn handle_output(&mut self, out: &Output, s: &PadState) -> (Vec<Vec<u8>>, Vec<Feedback>) {
        // Control-pipe writes other than HID SET_REPORT carry no feedback.
        if out.kind == OutKind::Control {
            return (Vec::new(), Vec::new());
        }
        match &mut self.emu {
            Emu::Xusb => (Vec::new(), xbox::x360_parse_output(&out.data).into_iter().collect()),
            Emu::Sony { model, .. } => (Vec::new(), sony::parse_output(*model, &out.data)),
            Emu::Switch(emu) => {
                let (replies, fb) = emu.handle_output(&out.data, s);
                (replies.into_iter().map(|r| r.to_vec()).collect(), fb)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pearbus_proto::{control, interfaces, ControlResult, Setup};

    #[test]
    fn identities_are_valid_on_the_wire() {
        for kind in [
            OutputKind::Xbox360,
            OutputKind::XboxOne,
            OutputKind::DualShock4,
            OutputKind::DualSense,
            OutputKind::SwitchPro,
        ] {
            let d = UsbDevice::new(kind, 5).unwrap();
            let back = Identity::decode(&d.identity.encode()).unwrap_or_else(|| panic!("{kind:?} rejected"));
            assert_eq!(back, d.identity);
            let total = u16::from_le_bytes([back.config[2], back.config[3]]) as usize;
            assert_eq!(total, back.config.len(), "{kind:?} wTotalLength");
            let ifs = interfaces(&back.config);
            assert!(ifs[0].endpoints.iter().any(|e| e.address == d.in_endpoint), "{kind:?}");
        }
        assert!(UsbDevice::new(OutputKind::Off, 1).is_none());
    }

    #[test]
    fn xusb_identity_and_reports() {
        let mut d = UsbDevice::new(OutputKind::XboxOne, 1).unwrap();
        assert_eq!(&d.identity.device[8..12], &[0x5E, 0x04, 0xEA, 0x02]);
        assert!(!d.identity.hardware_ids.iter().any(|h| h.contains("PID_02EA")));
        let caps =
            control(&d.identity, Setup { request_type: 0xC1, request: 1, value: 0x100, index: 0, length: 20 }, &[]);
        assert_eq!(caps, ControlResult::Data(XUSB_CAPS.to_vec()));
        let r = d.input_report(&PadState { lt: u16::MAX, ..PadState::default() }).unwrap();
        assert_eq!((r.len(), r[1], r[4]), (20, 0x14, 255));
        let out = Output { kind: OutKind::Interrupt, target: 0x01, data: vec![0, 8, 0, 200, 100, 0, 0, 0] };
        assert_eq!(d.handle_output(&out, &PadState::default()).1, vec![Feedback::Rumble { strong: 200, weak: 100 }]);
    }

    #[test]
    fn sony_features_and_descriptor() {
        let d = UsbDevice::new(OutputKind::DualSense, 2).unwrap();
        let f =
            control(&d.identity, Setup { request_type: 0xA1, request: 1, value: 0x0305, index: 0, length: 64 }, &[]);
        let ControlResult::Data(f) = f else { panic!("{f:?}") };
        assert_eq!(f[0], 0x05);
        let r =
            control(&d.identity, Setup { request_type: 0x81, request: 6, value: 0x2200, index: 0, length: 1024 }, &[]);
        assert_eq!(r, ControlResult::Data(descriptors::DUALSENSE.to_vec()));
    }

    #[test]
    fn switch_pro_handshake_replies() {
        let mut d = UsbDevice::new(OutputKind::SwitchPro, 3).unwrap();
        assert!(d.input_report(&PadState::default()).is_none(), "no streaming before the host asks");
        let (replies, _) = d.handle_output(
            &Output { kind: OutKind::Interrupt, target: 1, data: vec![0x80, 0x01] },
            &PadState::default(),
        );
        assert!(!replies.is_empty());
    }
}
