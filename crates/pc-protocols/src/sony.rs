//! Sony DualShock 4 and DualSense: input parsing, virtual-report encoding,
//! feature reports for emulation, and output (rumble/LED) reports.
//!
//! Report layouts follow the publicly documented formats (USB report `0x01`,
//! Bluetooth `0x11`/`0x31`, output `0x05`/`0x02`/`0x31`).

use crate::crc::sony_bt_crc;
use pc_core::io::Feedback;
use pc_core::pad::{
    axis_from_u8, axis_to_u8, dpad_to_hat, hat_to_dpad, trigger_from, trigger_to, Battery, Buttons, Motion, PadState,
    Touch,
};

/// Gyro counts per degree/second and accelerometer counts per g used for the
/// emulated pads (matching the calibration feature reports below).
pub const GYRO_PER_DPS: f32 = 16.384;
pub const ACCEL_PER_G: f32 = 8192.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SonyModel {
    DualShock4,
    DualSense,
}

#[inline]
fn le_i16(p: &[u8], o: usize) -> i16 {
    i16::from_le_bytes([p[o], p[o + 1]])
}

fn face_and_hat(b0: u8) -> Buttons {
    let mut b = hat_to_dpad(b0 & 0x0F);
    b.set(Buttons::WEST, b0 & 0x10 != 0);
    b.set(Buttons::SOUTH, b0 & 0x20 != 0);
    b.set(Buttons::EAST, b0 & 0x40 != 0);
    b.set(Buttons::NORTH, b0 & 0x80 != 0);
    b
}

fn shoulders(b1: u8) -> Buttons {
    let mut b = Buttons::NONE;
    b.set(Buttons::L1, b1 & 0x01 != 0);
    b.set(Buttons::R1, b1 & 0x02 != 0);
    b.set(Buttons::L2, b1 & 0x04 != 0);
    b.set(Buttons::R2, b1 & 0x08 != 0);
    b.set(Buttons::SELECT, b1 & 0x10 != 0);
    b.set(Buttons::START, b1 & 0x20 != 0);
    b.set(Buttons::L3, b1 & 0x40 != 0);
    b.set(Buttons::R3, b1 & 0x80 != 0);
    b
}

fn decode_touch(p: &[u8]) -> Touch {
    Touch {
        active: p[0] & 0x80 == 0,
        id: p[0] & 0x7F,
        x: p[1] as u16 | ((p[2] as u16 & 0x0F) << 8),
        y: (p[2] as u16 >> 4) | ((p[3] as u16) << 4),
    }
}

fn encode_touch(t: &Touch, out: &mut [u8]) {
    let x = t.x.min(1919);
    let y = t.y.min(1079);
    out[0] = (t.id & 0x7F) | if t.active { 0 } else { 0x80 };
    out[1] = (x & 0xFF) as u8;
    out[2] = ((x >> 8) as u8 & 0x0F) | (((y & 0x0F) as u8) << 4);
    out[3] = (y >> 4) as u8;
}

fn decode_motion(p: &[u8], gyro_at: usize, accel_at: usize) -> Motion {
    let g = |i: usize| le_i16(p, gyro_at + i * 2) as f32 / GYRO_PER_DPS;
    let a = |i: usize| le_i16(p, accel_at + i * 2) as f32 / ACCEL_PER_G;
    Motion { gyro: [g(0), g(1), g(2)], accel: [a(0), a(1), a(2)] }
}

fn encode_motion(m: Option<Motion>, out: &mut [u8], gyro_at: usize, accel_at: usize) {
    let m = m.unwrap_or(Motion { gyro: [0.0; 3], accel: [0.0, 1.0, 0.0] });
    for i in 0..3 {
        let g = (m.gyro[i] * GYRO_PER_DPS).round().clamp(-32768.0, 32767.0) as i16;
        let a = (m.accel[i] * ACCEL_PER_G).round().clamp(-32768.0, 32767.0) as i16;
        out[gyro_at + i * 2..gyro_at + i * 2 + 2].copy_from_slice(&g.to_le_bytes());
        out[accel_at + i * 2..accel_at + i * 2 + 2].copy_from_slice(&a.to_le_bytes());
    }
}

#[inline]
fn neg(v: i16) -> i16 {
    v.saturating_neg()
}

/// Parse a DualShock 4 or DualSense input report (USB `0x01`, BT `0x11`/`0x31`).
pub fn parse_input(model: SonyModel, data: &[u8]) -> Option<PadState> {
    let (p, full) = match (model, data.first()?) {
        (SonyModel::DualSense, 0x01) if data.len() >= 64 => (&data[1..], true),
        (SonyModel::DualSense, 0x01) if data.len() >= 10 => (&data[1..], false), // BT simple mode
        (SonyModel::DualSense, 0x31) if data.len() >= 65 => (&data[2..], true),
        (SonyModel::DualShock4, 0x01) if data.len() >= 10 => (&data[1..], data.len() >= 42),
        (SonyModel::DualShock4, 0x11) if data.len() >= 45 => (&data[3..], true),
        _ => return None,
    };
    let mut s = PadState {
        lx: axis_from_u8(p[0]),
        ly: neg(axis_from_u8(p[1])),
        rx: axis_from_u8(p[2]),
        ry: neg(axis_from_u8(p[3])),
        ..Default::default()
    };
    match model {
        SonyModel::DualSense if full => {
            s.lt = trigger_from(p[4] as u32, 255);
            s.rt = trigger_from(p[5] as u32, 255);
            s.buttons = face_and_hat(p[7]) | shoulders(p[8]);
            s.buttons.set(Buttons::GUIDE, p[9] & 0x01 != 0);
            s.buttons.set(Buttons::TOUCHPAD, p[9] & 0x02 != 0);
            s.buttons.set(Buttons::CAPTURE, p[9] & 0x04 != 0);
            // DualSense Edge: Fn L/R and back paddles.
            s.buttons.set(Buttons::EXTRA, p[9] & 0x30 != 0);
            s.buttons.set(Buttons::PADDLE1, p[9] & 0x40 != 0);
            s.buttons.set(Buttons::PADDLE2, p[9] & 0x80 != 0);
            s.motion = Some(decode_motion(p, 15, 21));
            s.touch = [decode_touch(&p[32..36]), decode_touch(&p[36..40])];
            let status = p[52];
            s.battery =
                Battery { percent: Some(((status & 0x0F) as u32 * 10).min(100) as u8), charging: (status >> 4) == 1 };
        }
        SonyModel::DualSense => {
            // Bluetooth "simple" report before the host enables full mode:
            // x, y, rx, ry, buttons[3], z, rz.
            s.buttons = face_and_hat(p[4]) | shoulders(p[5]);
            s.buttons.set(Buttons::GUIDE, p[6] & 0x01 != 0);
            s.buttons.set(Buttons::TOUCHPAD, p[6] & 0x02 != 0);
            s.lt = trigger_from(p[7] as u32, 255);
            s.rt = trigger_from(p[8] as u32, 255);
        }
        SonyModel::DualShock4 => {
            s.buttons = face_and_hat(p[4]) | shoulders(p[5]);
            s.buttons.set(Buttons::GUIDE, p[6] & 0x01 != 0);
            s.buttons.set(Buttons::TOUCHPAD, p[6] & 0x02 != 0);
            s.lt = trigger_from(p[7] as u32, 255);
            s.rt = trigger_from(p[8] as u32, 255);
            if full {
                s.motion = Some(decode_motion(p, 12, 18));
                let status = p[29];
                let cable = status & 0x10 != 0;
                let level = (status & 0x0F) as u32;
                s.battery = Battery {
                    percent: Some(if cable { (level * 100 / 11).min(100) } else { (level * 10).min(100) } as u8),
                    charging: cable && level < 11,
                };
                // First touch packet: count at 32, timestamp 33, points 34..42.
                if p[32] > 0 {
                    s.touch = [decode_touch(&p[34..38]), decode_touch(&p[38..42])];
                }
            }
        }
    }
    Some(s)
}

/// Encoder state for an emulated Sony pad (sequence numbers, timestamps).
#[derive(Clone, Debug, Default)]
pub struct SonyEncoder {
    seq: u8,
    timestamp: u32,
}

impl SonyEncoder {
    /// USB input report `0x01` (64 bytes) for an emulated DualShock 4.
    pub fn ds4_usb(&mut self, s: &PadState) -> [u8; 64] {
        let mut r = [0u8; 64];
        r[0] = 0x01;
        let p = &mut r[1..];
        p[0] = axis_to_u8(s.lx);
        p[1] = axis_to_u8(neg(s.ly));
        p[2] = axis_to_u8(s.rx);
        p[3] = axis_to_u8(neg(s.ry));
        p[4] = face_byte(s.buttons);
        p[5] = shoulder_byte(s);
        self.seq = self.seq.wrapping_add(1);
        p[6] = (s.buttons.contains(Buttons::GUIDE) as u8)
            | ((s.buttons.contains(Buttons::TOUCHPAD) as u8) << 1)
            | ((self.seq & 0x3F) << 2);
        p[7] = trigger_to(s.lt, 255) as u8;
        p[8] = trigger_to(s.rt, 255) as u8;
        // 5.33 µs ticks.
        self.timestamp = self.timestamp.wrapping_add(188);
        p[9..11].copy_from_slice(&(self.timestamp as u16).to_le_bytes());
        encode_motion(s.motion, p, 12, 18);
        let level = s.battery.percent.map_or(11, |v| (v as u32 * 11 / 100).min(11)) as u8;
        p[29] = level | 0x10; // cable connected
        p[32] = 1;
        p[33] = self.seq;
        encode_touch(&s.touch[0], &mut p[34..38]);
        encode_touch(&s.touch[1], &mut p[38..42]);
        r
    }

    /// USB input report `0x01` (64 bytes) for an emulated DualSense.
    pub fn dualsense_usb(&mut self, s: &PadState) -> [u8; 64] {
        let mut r = [0u8; 64];
        r[0] = 0x01;
        let p = &mut r[1..];
        p[0] = axis_to_u8(s.lx);
        p[1] = axis_to_u8(neg(s.ly));
        p[2] = axis_to_u8(s.rx);
        p[3] = axis_to_u8(neg(s.ry));
        p[4] = trigger_to(s.lt, 255) as u8;
        p[5] = trigger_to(s.rt, 255) as u8;
        self.seq = self.seq.wrapping_add(1);
        p[6] = self.seq;
        p[7] = face_byte(s.buttons);
        p[8] = shoulder_byte(s);
        p[9] = (s.buttons.contains(Buttons::GUIDE) as u8)
            | ((s.buttons.contains(Buttons::TOUCHPAD) as u8) << 1)
            | ((s.buttons.contains(Buttons::CAPTURE) as u8) << 2);
        encode_motion(s.motion, p, 15, 21);
        // 0.33 µs ticks.
        self.timestamp = self.timestamp.wrapping_add(12_000);
        p[27..31].copy_from_slice(&self.timestamp.to_le_bytes());
        encode_touch(&s.touch[0], &mut p[32..36]);
        encode_touch(&s.touch[1], &mut p[36..40]);
        let level = s.battery.percent.map_or(10, |v| (v as u32 / 10).min(10)) as u8;
        p[52] = level | if s.battery.charging { 0x10 } else { 0x00 };
        r
    }
}

fn face_byte(b: Buttons) -> u8 {
    dpad_to_hat(b)
        | ((b.contains(Buttons::WEST) as u8) << 4)
        | ((b.contains(Buttons::SOUTH) as u8) << 5)
        | ((b.contains(Buttons::EAST) as u8) << 6)
        | ((b.contains(Buttons::NORTH) as u8) << 7)
}

fn shoulder_byte(s: &PadState) -> u8 {
    let b = s.buttons;
    (b.contains(Buttons::L1) as u8)
        | ((b.contains(Buttons::R1) as u8) << 1)
        | (((b.contains(Buttons::L2) || s.lt > 0x2000) as u8) << 2)
        | (((b.contains(Buttons::R2) || s.rt > 0x2000) as u8) << 3)
        | ((b.contains(Buttons::SELECT) as u8) << 4)
        | ((b.contains(Buttons::START) as u8) << 5)
        | ((b.contains(Buttons::L3) as u8) << 6)
        | ((b.contains(Buttons::R3) as u8) << 7)
}

// ---------------------------------------------------------------------------
// Feature reports served by an emulated pad.
// ---------------------------------------------------------------------------

/// Motion calibration with unit scale for our encoders: gyro bias 0,
/// ±8847 counts at a reported speed of 540+540 → 16.384 counts per °/s;
/// accelerometer ±8192 counts per g.
fn calibration_block(out: &mut [u8]) {
    let vals: [i16; 17] =
        [0, 0, 0, 8847, -8847, 8847, -8847, 8847, -8847, 540, 540, 8192, -8192, 8192, -8192, 8192, -8192];
    for (i, v) in vals.iter().enumerate() {
        out[i * 2..i * 2 + 2].copy_from_slice(&v.to_le_bytes());
    }
}

/// Answer a GET_REPORT(feature) for an emulated pad.
pub fn feature_report(model: SonyModel, id: u8, mac: [u8; 6]) -> Option<Vec<u8>> {
    let mut r;
    match (model, id) {
        (SonyModel::DualShock4, 0x02) => {
            r = vec![0u8; 37];
            calibration_block(&mut r[1..]);
        }
        (SonyModel::DualShock4, 0x12) => {
            r = vec![0u8; 16];
            for i in 0..6 {
                r[1 + i] = mac[5 - i];
            }
            r[7..10].copy_from_slice(&[0x08, 0x25, 0x00]);
        }
        (SonyModel::DualShock4, 0xA3) => {
            r = vec![0u8; 49];
            r[1..12].copy_from_slice(b"Jan  1 2026");
            r[17..25].copy_from_slice(b"00:00:00");
            r[33..35].copy_from_slice(&0x0100u16.to_le_bytes()); // hardware version
            r[41..43].copy_from_slice(&0x0001u16.to_le_bytes()); // firmware version
        }
        (SonyModel::DualSense, 0x05) => {
            r = vec![0u8; 41];
            calibration_block(&mut r[1..]);
        }
        (SonyModel::DualSense, 0x09) => {
            r = vec![0u8; 20];
            for i in 0..6 {
                r[1 + i] = mac[5 - i];
            }
        }
        (SonyModel::DualSense, 0x20) => {
            r = vec![0u8; 64];
            r[1..12].copy_from_slice(b"Jan  1 2026");
            r[12..20].copy_from_slice(b"00:00:00");
            r[24..28].copy_from_slice(&0x0000_0611u32.to_le_bytes()); // hardware info
            r[28..32].copy_from_slice(&0x0110_002Au32.to_le_bytes()); // firmware version
            r[44..46].copy_from_slice(&0x0294u16.to_le_bytes()); // update version
        }
        _ => return None,
    }
    r[0] = id;
    Some(r)
}

// ---------------------------------------------------------------------------
// Output reports: from games (emulated pad) and to physical pads.
// ---------------------------------------------------------------------------

/// Decode an output report a game sent to an emulated pad.
pub fn parse_output(model: SonyModel, data: &[u8]) -> Vec<Feedback> {
    let mut fb = Vec::new();
    match (model, data.first()) {
        (SonyModel::DualShock4, Some(0x05)) if data.len() >= 9 => {
            if data[1] & 0x01 != 0 {
                fb.push(Feedback::Rumble { strong: data[5], weak: data[4] });
            }
            if data[1] & 0x02 != 0 {
                fb.push(Feedback::Led { r: data[6], g: data[7], b: data[8] });
            }
        }
        (SonyModel::DualSense, Some(0x02 | 0x31)) => {
            let p = if data[0] == 0x02 { &data[1..] } else { data.get(2..).unwrap_or(&[]) };
            if p.len() >= 47 {
                if p[0] & 0x03 != 0 {
                    fb.push(Feedback::Rumble { strong: p[3], weak: p[2] });
                }
                if p[1] & 0x04 != 0 {
                    fb.push(Feedback::Led { r: p[44], g: p[45], b: p[46] });
                }
                if p[1] & 0x10 != 0 {
                    fb.push(Feedback::Player(player_from_leds(p[43])));
                }
            }
        }
        _ => {}
    }
    fb
}

fn player_from_leds(bits: u8) -> u8 {
    match bits & 0x1F {
        0x04 => 1,
        0x0A => 2,
        0x15 => 3,
        0x1B => 4,
        0x1F => 5,
        0 => 0,
        _ => 1,
    }
}

fn player_leds(n: u8) -> u8 {
    match n {
        1 => 0x04,
        2 => 0x0A,
        3 => 0x15,
        4 => 0x1B,
        5..=8 => 0x1F,
        _ => 0,
    }
}

/// Output state accumulated for a physical Sony pad.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SonyOutput {
    pub strong: u8,
    pub weak: u8,
    pub led: [u8; 3],
    pub player: u8,
}

impl SonyOutput {
    pub fn apply(&mut self, fb: Feedback) {
        match fb {
            Feedback::Rumble { strong, weak } => {
                self.strong = strong;
                self.weak = weak;
            }
            Feedback::Led { r, g, b } => self.led = [r, g, b],
            Feedback::Player(p) => self.player = p,
            Feedback::TriggerRumble { .. } => {}
        }
    }

    /// DualShock 4 USB output report `0x05`.
    pub fn ds4_usb(&self) -> [u8; 32] {
        let mut r = [0u8; 32];
        r[0] = 0x05;
        r[1] = 0x07; // rumble | lightbar | flash
        r[4] = self.weak;
        r[5] = self.strong;
        r[6..9].copy_from_slice(&self.led);
        r
    }

    /// DualShock 4 Bluetooth output report `0x11` (with CRC).
    pub fn ds4_bt(&self) -> [u8; 78] {
        let mut r = [0u8; 78];
        r[0] = 0x11;
        r[1] = 0xC0; // HID + CRC
        r[3] = 0x07;
        r[6] = self.weak;
        r[7] = self.strong;
        r[8..11].copy_from_slice(&self.led);
        let crc = sony_bt_crc(0xA2, &r[..74]);
        r[74..78].copy_from_slice(&crc.to_le_bytes());
        r
    }

    fn dualsense_payload(&self, p: &mut [u8]) {
        p[0] = 0x01 | 0x02; // compatible vibration + haptics select
        p[1] = 0x04 | 0x10; // lightbar + player indicator
        p[2] = self.weak;
        p[3] = self.strong;
        p[38] = 0x02; // lightbar setup control enable
        p[41] = 0x02; // lightbar setup: light out (fade in)
        p[42] = 0x00; // LED brightness: high
        p[43] = player_leds(self.player);
        p[44..47].copy_from_slice(&self.led);
    }

    /// DualSense USB output report `0x02`.
    pub fn dualsense_usb(&self) -> [u8; 48] {
        let mut r = [0u8; 48];
        r[0] = 0x02;
        self.dualsense_payload(&mut r[1..]);
        r
    }

    /// DualSense Bluetooth output report `0x31` (with CRC).
    pub fn dualsense_bt(&self, seq: u8) -> [u8; 78] {
        let mut r = [0u8; 78];
        r[0] = 0x31;
        r[1] = (seq & 0x0F) << 4; // sequence tag
        r[2] = 0x10; // tag: no audio
        self.dualsense_payload(&mut r[3..]);
        let crc = sony_bt_crc(0xA2, &r[..74]);
        r[74..78].copy_from_slice(&crc.to_le_bytes());
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> PadState {
        let mut s = PadState {
            buttons: Buttons::SOUTH
                | Buttons::NORTH
                | Buttons::DPAD_UP
                | Buttons::DPAD_RIGHT
                | Buttons::L1
                | Buttons::R3
                | Buttons::START
                | Buttons::GUIDE
                | Buttons::TOUCHPAD,
            lx: 12800,
            ly: -25600,
            rx: -32768,
            ry: 32512,
            lt: trigger_from(200, 255),
            rt: trigger_from(17, 255),
            motion: Some(Motion { gyro: [100.0, -50.0, 0.0], accel: [0.0, 1.0, -0.5] }),
            ..Default::default()
        };
        s.touch[0] = Touch { active: true, id: 3, x: 1000, y: 500 };
        s.battery = Battery { percent: Some(80), charging: false };
        s
    }

    fn assert_close(a: &PadState, b: &PadState) {
        assert_eq!(a.buttons & !(Buttons::L2 | Buttons::R2), b.buttons & !(Buttons::L2 | Buttons::R2));
        for (x, y) in [(a.lx, b.lx), (a.ly, b.ly), (a.rx, b.rx), (a.ry, b.ry)] {
            assert!((x as i32 - y as i32).abs() <= 256, "{x} vs {y}");
        }
        assert!((a.lt as i32 - b.lt as i32).abs() <= 257);
        let (ma, mb) = (a.motion.unwrap(), b.motion.unwrap());
        for i in 0..3 {
            assert!((ma.gyro[i] - mb.gyro[i]).abs() < 0.1);
            assert!((ma.accel[i] - mb.accel[i]).abs() < 0.01);
        }
        assert_eq!(a.touch[0], b.touch[0]);
    }

    #[test]
    fn dualsense_round_trip() {
        let s = sample();
        let mut enc = SonyEncoder::default();
        let r = enc.dualsense_usb(&s);
        let back = parse_input(SonyModel::DualSense, &r).unwrap();
        assert_close(&s, &back);
        assert_eq!(back.battery.percent, Some(80));
    }

    #[test]
    fn ds4_round_trip() {
        let s = sample();
        let mut enc = SonyEncoder::default();
        let r = enc.ds4_usb(&s);
        let back = parse_input(SonyModel::DualShock4, &r).unwrap();
        assert_close(&s, &back);
    }

    #[test]
    fn output_reports_carry_feedback() {
        let mut o = SonyOutput::default();
        o.apply(Feedback::Rumble { strong: 200, weak: 50 });
        o.apply(Feedback::Led { r: 1, g: 2, b: 3 });
        o.apply(Feedback::Player(2));
        let usb = o.dualsense_usb();
        let fb = parse_output(SonyModel::DualSense, &usb);
        assert!(fb.contains(&Feedback::Rumble { strong: 200, weak: 50 }));
        assert!(fb.contains(&Feedback::Led { r: 1, g: 2, b: 3 }));
        assert!(fb.contains(&Feedback::Player(2)));
        let ds4 = parse_output(SonyModel::DualShock4, &o.ds4_usb());
        assert!(ds4.contains(&Feedback::Rumble { strong: 200, weak: 50 }));
        let bt = o.dualsense_bt(1);
        let crc = u32::from_le_bytes(bt[74..78].try_into().unwrap());
        assert_eq!(crc, sony_bt_crc(0xA2, &bt[..74]));
    }

    #[test]
    fn feature_reports_have_expected_sizes() {
        let mac = [1, 2, 3, 4, 5, 6];
        assert_eq!(feature_report(SonyModel::DualShock4, 0x02, mac).unwrap().len(), 37);
        assert_eq!(feature_report(SonyModel::DualShock4, 0x12, mac).unwrap()[1], 6);
        assert_eq!(feature_report(SonyModel::DualSense, 0x05, mac).unwrap().len(), 41);
        assert_eq!(feature_report(SonyModel::DualSense, 0x20, mac).unwrap().len(), 64);
        assert!(feature_report(SonyModel::DualSense, 0x77, mac).is_none());
    }
}
