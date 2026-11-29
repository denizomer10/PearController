//! Switch 1 Pro Controller and Joy-Con (USB/Bluetooth HID).

use super::{decode_battery, decode_buttons, unpack_stick};
use pc_core::pad::{axis_from_12bit, Motion, PadState};

/// Accelerometer counts per g and gyro degrees/second per count (±8 g, ±2000 °/s).
pub const ACCEL_PER_G: f32 = 4096.0;
pub const DPS_PER_COUNT: f32 = 0.061;

/// Per-stick calibration: centre and half-ranges from the controller's SPI flash.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StickCal {
    pub center_x: u16,
    pub center_y: u16,
    pub range_x: u16,
    pub range_y: u16,
}

impl Default for StickCal {
    fn default() -> Self {
        Self { center_x: 2048, center_y: 2048, range_x: 1600, range_y: 1600 }
    }
}

impl StickCal {
    #[inline]
    pub fn apply(&self, raw: (u16, u16)) -> (i16, i16) {
        (axis_from_12bit(raw.0, self.center_x, self.range_x), axis_from_12bit(raw.1, self.center_y, self.range_y))
    }

    /// Decode the 9-byte factory calibration block at SPI `0x603D` (left
    /// stick: above, centre, below) or `0x6046` (right: centre, below, above).
    pub fn from_spi(block: &[u8], right: bool) -> Self {
        let pair = |o: usize| unpack_stick(&block[o..o + 3]);
        let (above, center, below) = if right { (pair(6), pair(0), pair(3)) } else { (pair(0), pair(3), pair(6)) };
        Self {
            center_x: center.0,
            center_y: center.1,
            range_x: ((above.0 + below.0) / 2).max(1),
            range_y: ((above.1 + below.1) / 2).max(1),
        }
    }
}

/// Parse a standard full report (`0x30`) or subcommand reply (`0x21`).
pub fn parse(data: &[u8], left: &StickCal, right: &StickCal) -> Option<PadState> {
    if data.len() < 12 || !matches!(data[0], 0x30 | 0x21) {
        return None;
    }
    let (lx, ly) = left.apply(unpack_stick(&data[6..9]));
    let (rx, ry) = right.apply(unpack_stick(&data[9..12]));
    let buttons = decode_buttons(data[3], data[4], data[5]);
    let mut s = PadState { buttons, lx, ly, rx, ry, battery: decode_battery(data[2]), ..Default::default() };
    s.lt = if buttons.contains(pc_core::Buttons::L2) { 65535 } else { 0 };
    s.rt = if buttons.contains(pc_core::Buttons::R2) { 65535 } else { 0 };
    if data[0] == 0x30 && data.len() >= 25 {
        let v = |o: usize| i16::from_le_bytes([data[o], data[o + 1]]) as f32;
        s.motion = Some(Motion {
            accel: [v(13) / ACCEL_PER_G, v(15) / ACCEL_PER_G, v(17) / ACCEL_PER_G],
            gyro: [v(19) * DPS_PER_COUNT, v(21) * DPS_PER_COUNT, v(23) * DPS_PER_COUNT],
        });
    }
    Some(s)
}

/// Subcommand output report (`0x01`) with neutral rumble.
pub fn subcommand(seq: u8, id: u8, args: &[u8]) -> Vec<u8> {
    let mut r = vec![0x01, seq & 0x0F, 0x00, 0x01, 0x40, 0x40, 0x00, 0x01, 0x40, 0x40, id];
    r.extend_from_slice(args);
    r
}

/// Switch the pad to the `0x30` full report mode.
pub fn full_mode(seq: u8) -> Vec<u8> {
    subcommand(seq, 0x03, &[0x30])
}

/// Enable the 6-axis sensor.
pub fn enable_imu(seq: u8) -> Vec<u8> {
    subcommand(seq, 0x40, &[0x01])
}

/// Enable vibration.
pub fn enable_vibration(seq: u8) -> Vec<u8> {
    subcommand(seq, 0x48, &[0x01])
}

/// Read `len` bytes of SPI flash at `addr`.
pub fn spi_read(seq: u8, addr: u32, len: u8) -> Vec<u8> {
    let mut a = addr.to_le_bytes().to_vec();
    a.push(len);
    subcommand(seq, 0x10, &a)
}

/// Set the player LEDs (bitmask of four lights).
pub fn player_lights(seq: u8, mask: u8) -> Vec<u8> {
    subcommand(seq, 0x30, &[mask & 0x0F])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nintendo::{encode_buttons, pack_stick};
    use pc_core::Buttons;

    #[test]
    fn parses_full_report() {
        let mut r = [0u8; 49];
        r[0] = 0x30;
        r[2] = 0x90; // full battery, charging
        let (a, b, c) = encode_buttons(Buttons::EAST | Buttons::DPAD_UP | Buttons::R2);
        r[3] = a;
        r[4] = b;
        r[5] = c;
        pack_stick(2048 + 1600, 2048, &mut r[6..9]);
        pack_stick(2048, 2048 - 1600, &mut r[9..12]);
        r[13..15].copy_from_slice(&4096i16.to_le_bytes());
        let s = parse(&r, &StickCal::default(), &StickCal::default()).unwrap();
        assert!(s.pressed(Buttons::EAST | Buttons::DPAD_UP | Buttons::R2));
        assert_eq!((s.lx, s.ly, s.rx, s.ry), (32767, 0, 0, -32767));
        assert_eq!(s.rt, 65535);
        assert!((s.motion.unwrap().accel[0] - 1.0).abs() < 1e-3);
        assert_eq!(s.battery.percent, Some(100));
    }

    #[test]
    fn factory_calibration_block() {
        let mut block = [0u8; 9];
        pack_stick(1500, 1400, &mut block[0..3]); // above
        pack_stick(2000, 2100, &mut block[3..6]); // centre
        pack_stick(1700, 1600, &mut block[6..9]); // below
        let cal = StickCal::from_spi(&block, false);
        assert_eq!(cal, StickCal { center_x: 2000, center_y: 2100, range_x: 1600, range_y: 1500 });
    }
}
