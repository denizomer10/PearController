//! Nintendo controllers: Switch 1 (Pro, Joy-Con), Switch 2 (BLE) and
//! Switch Pro Controller emulation.

pub mod pro_emu;
pub mod rumble;
pub mod switch1;
pub mod switch2;

use pc_core::pad::{Battery, Buttons};

/// Decode the three shared Switch button bytes (right, shared, left) into
/// positional buttons (Nintendo A = east, B = south, X = north, Y = west).
pub fn decode_buttons(right: u8, shared: u8, left: u8) -> Buttons {
    let mut b = Buttons::NONE;
    b.set(Buttons::WEST, right & 0x01 != 0); // Y
    b.set(Buttons::NORTH, right & 0x02 != 0); // X
    b.set(Buttons::SOUTH, right & 0x04 != 0); // B
    b.set(Buttons::EAST, right & 0x08 != 0); // A
    b.set(Buttons::PADDLE2, right & 0x10 != 0); // SR (right Joy-Con)
    b.set(Buttons::PADDLE1, right & 0x20 != 0); // SL (right Joy-Con)
    b.set(Buttons::R1, right & 0x40 != 0);
    b.set(Buttons::R2, right & 0x80 != 0);
    b.set(Buttons::SELECT, shared & 0x01 != 0); // minus
    b.set(Buttons::START, shared & 0x02 != 0); // plus
    b.set(Buttons::R3, shared & 0x04 != 0);
    b.set(Buttons::L3, shared & 0x08 != 0);
    b.set(Buttons::GUIDE, shared & 0x10 != 0);
    b.set(Buttons::CAPTURE, shared & 0x20 != 0);
    b.set(Buttons::DPAD_DOWN, left & 0x01 != 0);
    b.set(Buttons::DPAD_UP, left & 0x02 != 0);
    b.set(Buttons::DPAD_RIGHT, left & 0x04 != 0);
    b.set(Buttons::DPAD_LEFT, left & 0x08 != 0);
    b.set(Buttons::PADDLE4, left & 0x10 != 0); // SR (left Joy-Con)
    b.set(Buttons::PADDLE3, left & 0x20 != 0); // SL (left Joy-Con)
    b.set(Buttons::L1, left & 0x40 != 0);
    b.set(Buttons::L2, left & 0x80 != 0);
    b
}

/// Inverse of [`decode_buttons`].
pub fn encode_buttons(b: Buttons) -> (u8, u8, u8) {
    let bit = |f: Buttons, v: u8| if b.contains(f) { v } else { 0 };
    let right = bit(Buttons::WEST, 0x01)
        | bit(Buttons::NORTH, 0x02)
        | bit(Buttons::SOUTH, 0x04)
        | bit(Buttons::EAST, 0x08)
        | bit(Buttons::R1, 0x40)
        | bit(Buttons::R2, 0x80);
    let shared = bit(Buttons::SELECT, 0x01)
        | bit(Buttons::START, 0x02)
        | bit(Buttons::R3, 0x04)
        | bit(Buttons::L3, 0x08)
        | bit(Buttons::GUIDE, 0x10)
        | bit(Buttons::CAPTURE, 0x20);
    let left = bit(Buttons::DPAD_DOWN, 0x01)
        | bit(Buttons::DPAD_UP, 0x02)
        | bit(Buttons::DPAD_RIGHT, 0x04)
        | bit(Buttons::DPAD_LEFT, 0x08)
        | bit(Buttons::L1, 0x40)
        | bit(Buttons::L2, 0x80);
    (right, shared, left)
}

/// 12-bit stick pair packed in three bytes.
#[inline]
pub fn unpack_stick(b: &[u8]) -> (u16, u16) {
    let x = b[0] as u16 | ((b[1] as u16 & 0x0F) << 8);
    let y = (b[1] as u16 >> 4) | ((b[2] as u16) << 4);
    (x, y)
}

#[inline]
pub fn pack_stick(x: u16, y: u16, out: &mut [u8]) {
    out[0] = (x & 0xFF) as u8;
    out[1] = ((x >> 8) as u8 & 0x0F) | (((y & 0x0F) as u8) << 4);
    out[2] = (y >> 4) as u8;
}

/// Battery nibble (high nibble of the status byte) → percentage.
pub fn decode_battery(status: u8) -> Battery {
    let level = (status >> 5) & 0x07; // 4 = full … 0 = empty
    Battery { percent: Some((level as u32 * 25).min(100) as u8), charging: status & 0x10 != 0 }
}

pub fn encode_battery(b: Battery) -> u8 {
    let level = b.percent.map_or(4, |p| ((p as u32 + 12) / 25).min(4)) as u8;
    (level << 5) | if b.charging { 0x10 } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn button_bytes_round_trip() {
        let b = Buttons::EAST | Buttons::SOUTH | Buttons::DPAD_LEFT | Buttons::GUIDE | Buttons::L2 | Buttons::START;
        let (r, s, l) = encode_buttons(b);
        assert_eq!(decode_buttons(r, s, l), b);
    }

    #[test]
    fn stick_and_battery_round_trip() {
        let mut out = [0u8; 3];
        pack_stick(0xABC, 0x123, &mut out);
        assert_eq!(unpack_stick(&out), (0xABC, 0x123));
        let b = Battery { percent: Some(75), charging: true };
        assert_eq!(decode_battery(encode_battery(b)), b);
    }
}
