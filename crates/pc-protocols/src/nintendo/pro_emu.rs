//! Switch Pro Controller emulation: input reports, the USB handshake
//! (`0x80` commands), subcommand replies (`0x21`) and a virtual SPI flash
//! with factory calibration that matches our encoders.

use super::{encode_battery, encode_buttons, pack_stick, rumble};
use pc_core::io::Feedback;
use pc_core::pad::{axis_to_12bit, PadState};

/// Stick half-range used by both the encoder and the SPI calibration.
pub const STICK_RANGE: u16 = 1600;
pub const ACCEL_PER_G: f32 = 4096.0;
pub const COUNTS_PER_DPS: f32 = 1.0 / 0.061;

pub const REPORT_LEN: usize = 64;

/// Virtual Switch Pro Controller.
#[derive(Clone, Debug)]
pub struct SwitchProEmu {
    mac: [u8; 6],
    timer: u8,
    /// `0x30` streaming enabled by the host.
    pub streaming: bool,
    pub imu_enabled: bool,
    pub vibration_enabled: bool,
    pub player_lights: u8,
}

impl SwitchProEmu {
    pub fn new(mac: [u8; 6]) -> Self {
        Self { mac, timer: 0, streaming: false, imu_enabled: false, vibration_enabled: false, player_lights: 0 }
    }

    fn header(&mut self, id: u8, s: &PadState, r: &mut [u8; REPORT_LEN]) {
        self.timer = self.timer.wrapping_add(3);
        r[0] = id;
        r[1] = self.timer;
        r[2] = encode_battery(s.battery) | 0x01; // USB powered
        let (a, b, c) = encode_buttons(s.buttons);
        r[3] = a;
        r[4] = b;
        r[5] = c;
        pack_stick(axis_to_12bit(s.lx, STICK_RANGE), axis_to_12bit(s.ly, STICK_RANGE), &mut r[6..9]);
        pack_stick(axis_to_12bit(s.rx, STICK_RANGE), axis_to_12bit(s.ry, STICK_RANGE), &mut r[9..12]);
        r[12] = 0x80; // vibrator input report
    }

    /// Standard full input report `0x30` (three identical IMU samples).
    pub fn input_report(&mut self, s: &PadState) -> [u8; REPORT_LEN] {
        let mut r = [0u8; REPORT_LEN];
        self.header(0x30, s, &mut r);
        if self.imu_enabled {
            if let Some(m) = s.motion {
                let enc = |v: f32| (v.round().clamp(-32768.0, 32767.0) as i16).to_le_bytes();
                for sample in 0..3 {
                    let base = 13 + sample * 12;
                    for i in 0..3 {
                        r[base + i * 2..base + i * 2 + 2].copy_from_slice(&enc(m.accel[i] * ACCEL_PER_G));
                        r[base + 6 + i * 2..base + 8 + i * 2].copy_from_slice(&enc(m.gyro[i] * COUNTS_PER_DPS));
                    }
                }
            }
        }
        r
    }

    /// Handle an output report from the host. Returns reports to send back
    /// and feedback for the physical pad.
    pub fn handle_output(&mut self, data: &[u8], s: &PadState) -> (Vec<[u8; REPORT_LEN]>, Vec<Feedback>) {
        let mut replies = Vec::new();
        let mut fb = Vec::new();
        match data.first() {
            Some(0x80) if data.len() >= 2 => {
                let mut r = [0u8; REPORT_LEN];
                r[0] = 0x81;
                r[1] = data[1];
                match data[1] {
                    0x01 => {
                        r[3] = 0x03; // Pro Controller
                        for i in 0..6 {
                            r[4 + i] = self.mac[5 - i];
                        }
                        replies.push(r);
                    }
                    0x02 | 0x03 => replies.push(r),
                    0x04 => self.streaming = true,
                    0x05 => self.streaming = false,
                    _ => {}
                }
            }
            Some(0x01) if data.len() >= 11 => {
                if self.vibration_enabled {
                    fb.extend(rumble_feedback(&data[2..10]));
                }
                replies.push(self.subcommand_reply(data[10], &data[11..], s));
            }
            Some(0x10) if data.len() >= 10 && self.vibration_enabled => {
                fb.extend(rumble_feedback(&data[2..10]));
            }
            _ => {}
        }
        if self.player_lights != 0 {
            fb.push(Feedback::Player((self.player_lights & 0x0F).trailing_zeros() as u8 + 1));
        }
        (replies, fb)
    }

    fn subcommand_reply(&mut self, id: u8, args: &[u8], s: &PadState) -> [u8; REPORT_LEN] {
        let mut r = [0u8; REPORT_LEN];
        self.header(0x21, s, &mut r);
        r[14] = id;
        let (ack, data): (u8, Vec<u8>) = match id {
            0x02 => {
                let mut d = vec![0x04, 0x21, 0x03, 0x02];
                d.extend_from_slice(&self.mac);
                d.extend_from_slice(&[0x01, 0x02]);
                (0x82, d)
            }
            0x03 => {
                self.streaming = true;
                (0x80, vec![])
            }
            0x04 => (0x83, vec![0; 14]),
            0x10 if args.len() >= 5 => {
                let addr = u32::from_le_bytes([args[0], args[1], args[2], args[3]]);
                let len = args[4].min(0x1D);
                let mut d = args[..5].to_vec();
                d.extend((0..len as u32).map(|i| spi_byte(addr + i)));
                (0x90, d)
            }
            0x30 => {
                self.player_lights = args.first().copied().unwrap_or(0);
                (0x80, vec![])
            }
            0x40 => {
                self.imu_enabled = args.first().copied().unwrap_or(0) != 0;
                (0x80, vec![])
            }
            0x48 => {
                self.vibration_enabled = args.first().copied().unwrap_or(0) != 0;
                (0x80, vec![])
            }
            0x21 => (0xA0, vec![0x01, 0x00, 0xFF, 0x00, 0x08, 0x00, 0x1B, 0x01]),
            _ => (0x80, vec![]),
        };
        r[13] = ack;
        let n = data.len().min(REPORT_LEN - 15);
        r[15..15 + n].copy_from_slice(&data[..n]);
        r
    }
}

fn rumble_feedback(data: &[u8]) -> Option<Feedback> {
    let (l_lo, l_hi) = rumble::decode(&data[0..4]);
    let (r_lo, r_hi) = rumble::decode(&data[4..8]);
    Some(Feedback::Rumble { strong: l_lo.max(r_lo), weak: l_hi.max(r_hi) })
}

/// Byte of the virtual SPI flash.
pub fn spi_byte(addr: u32) -> u8 {
    // Factory stick calibration: left (above, centre, below), right (centre, below, above).
    const CENTER: u16 = 2048;
    let stick_block = |right: bool| -> [u8; 9] {
        let mut b = [0u8; 9];
        let (first, second, third) = if right {
            ((CENTER, CENTER), (STICK_RANGE, STICK_RANGE), (STICK_RANGE, STICK_RANGE))
        } else {
            ((STICK_RANGE, STICK_RANGE), (CENTER, CENTER), (STICK_RANGE, STICK_RANGE))
        };
        pack_stick(first.0, first.1, &mut b[0..3]);
        pack_stick(second.0, second.1, &mut b[3..6]);
        pack_stick(third.0, third.1, &mut b[6..9]);
        b
    };
    match addr {
        0x6012 => 0x03, // device type: Pro Controller
        0x601B => 0x01, // colours present
        // Factory IMU calibration: accel origin 0, sensitivity 16384; gyro origin 0, sensitivity 13371.
        0x6020..=0x6037 => {
            let words: [i16; 12] = [0, 0, 0, 16384, 16384, 16384, 0, 0, 0, 13371, 13371, 13371];
            let o = (addr - 0x6020) as usize;
            words[o / 2].to_le_bytes()[o % 2]
        }
        0x603D..=0x6045 => stick_block(false)[(addr - 0x603D) as usize],
        0x6046..=0x604E => stick_block(true)[(addr - 0x6046) as usize],
        0x6050..=0x6052 => 0x32, // body colour
        0x6053..=0x6055 => 0xFF, // button colour
        0x6056..=0x605B => 0x32, // grip colours
        _ => 0xFF,               // unprogrammed (no user calibration)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nintendo::switch1::{self, StickCal};
    use pc_core::pad::Motion;
    use pc_core::Buttons;

    #[test]
    fn usb_handshake() {
        let mut emu = SwitchProEmu::new([1, 2, 3, 4, 5, 6]);
        let s = PadState::default();
        let (r, _) = emu.handle_output(&[0x80, 0x01], &s);
        assert_eq!(&r[0][..4], &[0x81, 0x01, 0x00, 0x03]);
        assert_eq!(r[0][4], 6);
        assert_eq!(emu.handle_output(&[0x80, 0x02], &s).0[0][..2], [0x81, 0x02]);
        assert!(emu.handle_output(&[0x80, 0x04], &s).0.is_empty());
        assert!(emu.streaming);
    }

    #[test]
    fn spi_calibration_matches_encoder() {
        let mut emu = SwitchProEmu::new([0; 6]);
        let s = PadState::default();
        let read = |emu: &mut SwitchProEmu, addr: u32, len: u8| {
            let req = switch1::spi_read(0, addr, len);
            emu.handle_output(&req, &s).0[0]
        };
        let left = read(&mut emu, 0x603D, 9);
        assert_eq!(left[13], 0x90);
        assert_eq!(left[14], 0x10);
        let cal_l = StickCal::from_spi(&left[20..29], false);
        let right = read(&mut emu, 0x6046, 9);
        let cal_r = StickCal::from_spi(&right[20..29], true);
        assert_eq!(cal_l, StickCal::default());
        assert_eq!(cal_r, StickCal::default());

        // Our 0x30 reports decode back through the same calibration.
        emu.handle_output(&switch1::enable_imu(1), &s);
        let st = PadState {
            buttons: Buttons::EAST | Buttons::GUIDE | Buttons::DPAD_LEFT,
            lx: 16000,
            ly: -32767,
            rx: 32767,
            ry: 0,
            motion: Some(Motion { gyro: [90.0, 0.0, -45.0], accel: [0.0, 0.0, 1.0] }),
            ..Default::default()
        };
        let back = switch1::parse(&emu.input_report(&st), &cal_l, &cal_r).unwrap();
        assert!(back.pressed(Buttons::EAST | Buttons::GUIDE | Buttons::DPAD_LEFT));
        assert!((back.lx as i32 - 16000).abs() < 40);
        assert_eq!(back.ly, -32767);
        let m = back.motion.unwrap();
        assert!((m.gyro[0] - 90.0).abs() < 0.1 && (m.accel[2] - 1.0).abs() < 0.01);
    }

    #[test]
    fn device_info_and_rumble() {
        let mut emu = SwitchProEmu::new([0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF]);
        let s = PadState::default();
        let info = emu.handle_output(&switch1::subcommand(0, 0x02, &[]), &s).0[0];
        assert_eq!(info[13], 0x82);
        assert_eq!(info[17], 0x03);
        emu.handle_output(&switch1::enable_vibration(1), &s);
        let mut out = vec![0x10, 0x02];
        out.extend_from_slice(&rumble::encode(255, 0));
        out.extend_from_slice(&rumble::encode(255, 0));
        let (_, fb) = emu.handle_output(&out, &s);
        assert!(matches!(fb[0], Feedback::Rumble { strong, .. } if strong > 200));
    }
}
