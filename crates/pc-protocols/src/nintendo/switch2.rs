//! Switch 2 Joy-Con 2 and Pro Controller 2 over Bluetooth LE (GATT).
//!
//! Ported from PearRuntime's `pear-controller`. Command packet layouts were
//! documented by the open-source BlueRetro and JoyCon2Mac projects.

use pc_core::pad::{axis_from_12bit, Buttons, Motion, PadState};
use pc_core::DeviceKind;

use super::unpack_stick;

pub const BLE_COMPANY_ID: u16 = 0x0553;
pub const SERVICE_UUID: &str = "AB7DE9BE-89FE-49AD-828F-118F09DF7FD0";
pub const CMD_CHAR_UUID: &str = "AB7DE9BE-89FE-49AD-828F-118F09DF7FD1";
pub const CTRL_CHAR_UUID: &str = "649D4AC9-8EB7-4E6C-AF44-1EA54FE5F005";
pub const RESPONSE_CHAR_UUID: &str = "C765A961-D9D8-4D36-A20A-5315B111836A";
pub const COMMON_INPUT_UUID: &str = "AB7DE9BE-89FE-49AD-828F-118F09DF7FD2";
pub const JC2_L_INPUT_UUID: &str = "CC1BBBB5-7354-4D32-A716-A81CB241A32A";
pub const JC2_R_INPUT_UUID: &str = "D5A9E01E-2FFC-4CCA-B20C-8B67142BF442";
pub const PRO2_INPUT_UUID: &str = "7492866C-EC3E-4619-8258-32755FFCC0F8";

pub fn is_input_char(uuid: &str) -> bool {
    [COMMON_INPUT_UUID, JC2_L_INPUT_UUID, JC2_R_INPUT_UUID, PRO2_INPUT_UUID]
        .iter()
        .any(|u| u.eq_ignore_ascii_case(uuid))
}

pub fn kind_from_char(uuid: &str) -> Option<DeviceKind> {
    if uuid.eq_ignore_ascii_case(JC2_L_INPUT_UUID) {
        Some(DeviceKind::Switch2JoyConLeft)
    } else if uuid.eq_ignore_ascii_case(JC2_R_INPUT_UUID) {
        Some(DeviceKind::Switch2JoyConRight)
    } else if uuid.eq_ignore_ascii_case(PRO2_INPUT_UUID) {
        Some(DeviceKind::Switch2Pro)
    } else {
        None
    }
}

/// Inspect BLE manufacturer data (company `0x0553`) for a Switch 2 product id.
pub fn parse_manufacturer_data(data: &[u8]) -> Option<(u16, DeviceKind)> {
    if data.len() < 8 {
        return None;
    }
    let company = u16::from_le_bytes([data[0], data[1]]);
    if company == BLE_COMPANY_ID && data[4] == 0x03 && data[5] == 0x7E && data[6] == 0x05 {
        let pid = 0x2000 | data[7] as u16;
        return crate::devices::classify(crate::devices::VID_NINTENDO, pid).map(|k| (pid, k));
    }
    None
}

pub fn kind_from_name(name: &str) -> Option<DeviceKind> {
    let l = name.to_ascii_lowercase();
    if l.contains("joy-con 2") || l.contains("joycon 2") {
        return Some(if l.contains("(r)") || l.contains("right") {
            DeviceKind::Switch2JoyConRight
        } else {
            DeviceKind::Switch2JoyConLeft
        });
    }
    if l.contains("pro controller 2") || l.contains("switch 2 pro") {
        return Some(DeviceKind::Switch2Pro);
    }
    None
}

/// Player LED command (`0x09 0x91 0x01 0x07`).
pub fn player_led_packet(player: u8) -> [u8; 16] {
    const MAP: [u8; 8] = [0x01, 0x02, 0x04, 0x08, 0x03, 0x06, 0x0C, 0x0F];
    let idx = player.clamp(1, 8) as usize - 1;
    [0x09, 0x91, 0x01, 0x07, 0x00, 0x08, 0x00, 0x00, MAP[idx], 0, 0, 0, 0, 0, 0, 0]
}

/// IMU enable sequence (`0x0C 0x91 0x01 0x02` then `0x04`).
pub fn imu_init_packets() -> [[u8; 12]; 2] {
    [
        [0x0C, 0x91, 0x01, 0x02, 0x00, 0x04, 0x00, 0x00, 0xFF, 0x00, 0x00, 0x00],
        [0x0C, 0x91, 0x01, 0x04, 0x00, 0x04, 0x00, 0x00, 0xFF, 0x00, 0x00, 0x00],
    ]
}

/// Haptics configuration command (`0x0A 0x91 0x01 0x08`).
pub fn vibration_config_packet() -> [u8; 28] {
    [
        0x0A, 0x91, 0x01, 0x08, 0x00, 0x14, 0x00, 0x00, 0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x35,
        0x00, 0x46, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    ]
}

/// Rumble block (`0x50 | seq`) for the vibration characteristic.
pub fn vibration_packet(seq: u8, amplitude: u8) -> [u8; 42] {
    let mut pkt = [0u8; 42];
    if amplitude > 0 {
        let amp10: u64 = 64 + ((amplitude as u64) * 704 + 127) / 255;
        let freq: u64 = 512;
        let packed: u64 = ((amp10 & 0x3FF) << 30) | ((freq & 0x3FF) << 20) | ((amp10 & 0x3FF) << 10) | (freq & 0x3FF);
        let header = 0x50 | (seq & 0x0F);
        for offset in [1usize, 17] {
            pkt[offset] = header;
            for i in 0..5 {
                pkt[offset + 1 + i] = ((packed >> (8 * i)) & 0xFF) as u8;
            }
        }
    }
    pkt
}

/// Auto-learned stick centres (the first plausible sample is the centre).
#[derive(Clone, Copy, Debug, Default)]
pub struct StickCal {
    centers: [Option<u16>; 4],
}

impl StickCal {
    fn axis(&mut self, i: usize, raw: u16) -> i16 {
        let c = *self.centers[i].get_or_insert(if (1350..=2650).contains(&raw) { raw } else { 2048 });
        axis_from_12bit(raw, c, 1250)
    }

    fn stick(&mut self, base: usize, b: &[u8]) -> (i16, i16) {
        let (x, y) = unpack_stick(b);
        (self.axis(base, x), self.axis(base + 1, y))
    }
}

fn decode_imu(data: &[u8]) -> Option<Motion> {
    if data.len() < 0x3C {
        return None;
    }
    let v = |o: usize| i16::from_le_bytes([data[o], data[o + 1]]) as f32;
    Some(Motion {
        accel: [v(0x30) / 4096.0, v(0x32) / 4096.0, v(0x34) / 4096.0],
        gyro: [v(0x36) * (360.0 / 48000.0), v(0x38) * (360.0 / 48000.0), v(0x3A) * (360.0 / 48000.0)],
    })
}

fn right_face(b: u8, s: &mut Buttons) {
    s.set(Buttons::WEST, b & 0x01 != 0); // Y
    s.set(Buttons::NORTH, b & 0x02 != 0); // X
    s.set(Buttons::SOUTH, b & 0x04 != 0); // B
    s.set(Buttons::EAST, b & 0x08 != 0); // A
    s.set(Buttons::R1, b & 0x40 != 0);
    s.set(Buttons::R2, b & 0x80 != 0);
}

fn left_dpad(b: u8, s: &mut Buttons) {
    s.set(Buttons::DPAD_DOWN, b & 0x01 != 0);
    s.set(Buttons::DPAD_UP, b & 0x02 != 0);
    s.set(Buttons::DPAD_RIGHT, b & 0x04 != 0);
    s.set(Buttons::DPAD_LEFT, b & 0x08 != 0);
    s.set(Buttons::L1, b & 0x40 != 0);
    s.set(Buttons::L2, b & 0x80 != 0);
}

/// Parse a Switch 2 input notification.
pub fn parse(kind: DeviceKind, data: &[u8], cal: &mut StickCal) -> Option<PadState> {
    if data.len() < 9 {
        return None;
    }
    let mut s = PadState::default();
    let mut b = Buttons::NONE;
    if data[1] == 0x20 || (data[4] == 0x07 && data[8] == 0x30) {
        // Compact report: [counter, 0x20, btn_lo, btn_hi, 0x07, stick(3), 0x30, ...]
        if kind == DeviceKind::Switch2JoyConRight {
            (s.rx, s.ry) = cal.stick(2, &data[5..8]);
            right_face(data[2], &mut b);
        } else {
            (s.lx, s.ly) = cal.stick(0, &data[5..8]);
            left_dpad(data[3], &mut b);
        }
    } else {
        if data.len() < 16 {
            return None;
        }
        let (b4, b5, b6) = (data[4], data[5], data[6]);
        match kind {
            DeviceKind::Switch2JoyConRight => {
                right_face(b4, &mut b);
                b.set(Buttons::PADDLE2, b4 & 0x10 != 0); // GR
                b.set(Buttons::PADDLE1, b4 & 0x20 != 0); // GL
                b.set(Buttons::START, b5 & 0x02 != 0);
                b.set(Buttons::R3, b5 & 0x04 != 0);
                b.set(Buttons::GUIDE, b5 & 0x10 != 0);
                b.set(Buttons::EXTRA, b5 & 0x40 != 0); // C
                (s.rx, s.ry) = cal.stick(2, &data[13..16]);
            }
            DeviceKind::Switch2JoyConLeft => {
                b.set(Buttons::SELECT, b5 & 0x01 != 0);
                b.set(Buttons::L3, b5 & 0x08 != 0);
                b.set(Buttons::CAPTURE, b5 & 0x20 != 0);
                left_dpad(b6, &mut b);
                b.set(Buttons::PADDLE4, b6 & 0x10 != 0); // GR
                b.set(Buttons::PADDLE3, b6 & 0x20 != 0); // GL
                (s.lx, s.ly) = cal.stick(0, &data[10..13]);
            }
            _ => {
                right_face(b4, &mut b);
                b.set(Buttons::SELECT, b5 & 0x01 != 0);
                b.set(Buttons::START, b5 & 0x02 != 0);
                b.set(Buttons::R3, b5 & 0x04 != 0);
                b.set(Buttons::L3, b5 & 0x08 != 0);
                b.set(Buttons::GUIDE, b5 & 0x10 != 0);
                b.set(Buttons::CAPTURE, b5 & 0x20 != 0);
                b.set(Buttons::EXTRA, b5 & 0x40 != 0);
                left_dpad(b6, &mut b);
                (s.lx, s.ly) = cal.stick(0, &data[10..13]);
                (s.rx, s.ry) = cal.stick(2, &data[13..16]);
            }
        }
    }
    s.buttons = b;
    s.lt = if b.contains(Buttons::L2) { 65535 } else { 0 };
    s.rt = if b.contains(Buttons::R2) { 65535 } else { 0 };
    s.motion = decode_imu(data);
    Some(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nintendo::pack_stick;

    #[test]
    fn pro2_full_report() {
        let mut d = [0u8; 0x3C];
        d[4] = 0x08 | 0x80; // A, ZR
        d[5] = 0x10; // Home
        d[6] = 0x02; // Up
        pack_stick(2048, 2048, &mut d[10..13]);
        pack_stick(2048, 2048, &mut d[13..16]);
        d[0x30..0x32].copy_from_slice(&4096i16.to_le_bytes());
        let mut cal = StickCal::default();
        let s = parse(DeviceKind::Switch2Pro, &d, &mut cal).unwrap();
        assert!(s.pressed(Buttons::EAST | Buttons::R2 | Buttons::GUIDE | Buttons::DPAD_UP));
        assert_eq!(s.rt, 65535);
        assert!((s.motion.unwrap().accel[0] - 1.0).abs() < 1e-3);
        // Learned centre: a later deflection reads as positive X.
        pack_stick(2048 + 1250, 2048, &mut d[10..13]);
        assert_eq!(parse(DeviceKind::Switch2Pro, &d, &mut cal).unwrap().lx, 32767);
    }

    #[test]
    fn manufacturer_data() {
        let d = [0x53, 0x05, 0x01, 0x00, 0x03, 0x7E, 0x05, 0x69];
        assert_eq!(parse_manufacturer_data(&d), Some((0x2069, DeviceKind::Switch2Pro)));
        assert_eq!(kind_from_name("Joy-Con 2 (R)"), Some(DeviceKind::Switch2JoyConRight));
    }
}
