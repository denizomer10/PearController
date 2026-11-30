//! Xbox 360 (XUSB), Xbox One/Series (GIP over USB) and Xbox Bluetooth HID.

use pc_core::io::Feedback;
use pc_core::pad::{axis_from_u16, axis_to_u16, dpad_to_hat, hat_to_dpad, trigger_from, trigger_to, Buttons, PadState};

// ---------------------------------------------------------------------------
// Xbox 360 — 20-byte XUSB input report.
// ---------------------------------------------------------------------------

const X360_BITS: [(u16, Buttons); 15] = [
    (0x0001, Buttons::DPAD_UP),
    (0x0002, Buttons::DPAD_DOWN),
    (0x0004, Buttons::DPAD_LEFT),
    (0x0008, Buttons::DPAD_RIGHT),
    (0x0010, Buttons::START),
    (0x0020, Buttons::SELECT),
    (0x0040, Buttons::L3),
    (0x0080, Buttons::R3),
    (0x0100, Buttons::L1),
    (0x0200, Buttons::R1),
    (0x0400, Buttons::GUIDE),
    (0x1000, Buttons::SOUTH),
    (0x2000, Buttons::EAST),
    (0x4000, Buttons::WEST),
    (0x8000, Buttons::NORTH),
];

pub fn x360_parse(data: &[u8]) -> Option<PadState> {
    if data.len() < 14 || data[0] != 0x00 || data[1] < 0x14 {
        return None;
    }
    let bits = u16::from_le_bytes([data[2], data[3]]);
    let mut s = PadState::default();
    for (mask, b) in X360_BITS {
        s.buttons.set(b, bits & mask != 0);
    }
    s.lt = trigger_from(data[4] as u32, 255);
    s.rt = trigger_from(data[5] as u32, 255);
    let ax = |o: usize| i16::from_le_bytes([data[o], data[o + 1]]);
    s.lx = ax(6);
    s.ly = ax(8);
    s.rx = ax(10);
    s.ry = ax(12);
    Some(s)
}

pub fn x360_encode(s: &PadState) -> [u8; 20] {
    let mut r = [0u8; 20];
    r[1] = 0x14;
    let mut bits = 0u16;
    for (mask, b) in X360_BITS {
        if s.buttons.contains(b) {
            bits |= mask;
        }
    }
    r[2..4].copy_from_slice(&bits.to_le_bytes());
    r[4] = trigger_to(s.lt, 255) as u8;
    r[5] = trigger_to(s.rt, 255) as u8;
    for (o, v) in [(6, s.lx), (8, s.ly), (10, s.rx), (12, s.ry)] {
        r[o..o + 2].copy_from_slice(&v.to_le_bytes());
    }
    r
}

/// Host → pad: `00 08 00 big small ..` rumble or `01 03 nn` LED.
pub fn x360_parse_output(data: &[u8]) -> Option<Feedback> {
    match data {
        [0x00, 0x08, _, big, small, ..] => Some(Feedback::Rumble { strong: *big, weak: *small }),
        [0x01, 0x03, led, ..] => Some(Feedback::Player(match led {
            0x02 | 0x06 => 1,
            0x03 | 0x07 => 2,
            0x04 | 0x08 => 3,
            0x05 | 0x09 => 4,
            _ => 0,
        })),
        _ => None,
    }
}

pub fn x360_rumble(strong: u8, weak: u8) -> [u8; 8] {
    [0x00, 0x08, 0x00, strong, weak, 0x00, 0x00, 0x00]
}

// ---------------------------------------------------------------------------
// Xbox One / Series — GIP over USB.
// ---------------------------------------------------------------------------

pub const GIP_INPUT: u8 = 0x20;
pub const GIP_GUIDE: u8 = 0x07;
pub const GIP_RUMBLE: u8 = 0x09;

const GIP_BITS: [(u16, Buttons); 14] = [
    (0x0004, Buttons::START),
    (0x0008, Buttons::SELECT),
    (0x0010, Buttons::SOUTH),
    (0x0020, Buttons::EAST),
    (0x0040, Buttons::WEST),
    (0x0080, Buttons::NORTH),
    (0x0100, Buttons::DPAD_UP),
    (0x0200, Buttons::DPAD_DOWN),
    (0x0400, Buttons::DPAD_LEFT),
    (0x0800, Buttons::DPAD_RIGHT),
    (0x1000, Buttons::L1),
    (0x2000, Buttons::R1),
    (0x4000, Buttons::L3),
    (0x8000, Buttons::R3),
];

/// Parse a GIP input (`0x20`) or guide (`0x07`) message into `state`
/// (guide arrives separately, so the previous state is updated in place).
pub fn gip_parse(data: &[u8], state: &mut PadState) -> bool {
    match data.first() {
        Some(&GIP_INPUT) if data.len() >= 18 => {
            let p = &data[4..];
            let bits = u16::from_le_bytes([p[0], p[1]]);
            let guide = state.buttons.contains(Buttons::GUIDE);
            let mut b = Buttons::NONE;
            for (mask, f) in GIP_BITS {
                b.set(f, bits & mask != 0);
            }
            b.set(Buttons::GUIDE, guide);
            // Series controllers append the Share button; Elite 2 the paddles.
            if data.len() >= 23 && data.len() < 30 {
                b.set(Buttons::CAPTURE, data[18] & 0x01 != 0);
            }
            state.buttons = b;
            state.lt = trigger_from(u16::from_le_bytes([p[2], p[3]]) as u32, 1023);
            state.rt = trigger_from(u16::from_le_bytes([p[4], p[5]]) as u32, 1023);
            let ax = |o: usize| i16::from_le_bytes([p[o], p[o + 1]]);
            state.lx = ax(6);
            state.ly = ax(8);
            state.rx = ax(10);
            state.ry = ax(12);
            true
        }
        Some(&GIP_GUIDE) if data.len() >= 5 => {
            state.buttons.set(Buttons::GUIDE, data[4] & 0x01 != 0);
            true
        }
        _ => false,
    }
}

/// Sequence counters for an emulated GIP device.
#[derive(Clone, Debug, Default)]
pub struct GipEncoder {
    seq: u8,
    guide: bool,
}

impl GipEncoder {
    fn next(&mut self) -> u8 {
        self.seq = self.seq.wrapping_add(1).max(1);
        self.seq
    }

    /// Input message `0x20` (18 bytes).
    pub fn input(&mut self, s: &PadState) -> [u8; 18] {
        let mut r = [0u8; 18];
        r[0] = GIP_INPUT;
        r[1] = 0x00;
        r[2] = self.next();
        r[3] = 0x0E;
        let mut bits = 0u16;
        for (mask, f) in GIP_BITS {
            if s.buttons.contains(f) {
                bits |= mask;
            }
        }
        r[4..6].copy_from_slice(&bits.to_le_bytes());
        r[6..8].copy_from_slice(&(trigger_to(s.lt, 1023) as u16).to_le_bytes());
        r[8..10].copy_from_slice(&(trigger_to(s.rt, 1023) as u16).to_le_bytes());
        for (o, v) in [(10, s.lx), (12, s.ly), (14, s.rx), (16, s.ry)] {
            r[o..o + 2].copy_from_slice(&v.to_le_bytes());
        }
        r
    }

    /// Guide message `0x07`, only when the guide state changed.
    pub fn guide(&mut self, s: &PadState) -> Option<[u8; 6]> {
        let pressed = s.buttons.contains(Buttons::GUIDE);
        if pressed == self.guide {
            return None;
        }
        self.guide = pressed;
        Some([GIP_GUIDE, 0x20, self.next(), 0x02, pressed as u8, 0x5B])
    }

    /// Rumble command for a physical Xbox One pad.
    pub fn rumble(&mut self, strong: u8, weak: u8, left_trigger: u8, right_trigger: u8) -> [u8; 13] {
        let pct = |v: u8| ((v as u32 * 100 + 127) / 255) as u8;
        [
            GIP_RUMBLE,
            0x00,
            self.next(),
            0x09,
            0x00,
            0x0F,
            pct(left_trigger),
            pct(right_trigger),
            pct(strong),
            pct(weak),
            0xFF,
            0x00,
            0xEB,
        ]
    }
}

/// Decode a GIP rumble command (`0x09`) sent to an emulated pad.
pub fn gip_parse_output(data: &[u8]) -> Vec<Feedback> {
    let mut fb = Vec::new();
    if data.len() >= 10 && data[0] == GIP_RUMBLE {
        let up = |v: u8| ((v.min(100) as u32 * 255 + 50) / 100) as u8;
        let mask = data[5];
        if mask & 0x0C != 0 || mask == 0 {
            fb.push(Feedback::Rumble { strong: up(data[8]), weak: up(data[9]) });
        }
        if mask & 0x03 != 0 {
            fb.push(Feedback::TriggerRumble { left: up(data[6]), right: up(data[7]) });
        }
    }
    fb
}

// ---------------------------------------------------------------------------
// Xbox One S / Series over Bluetooth (HID report 0x01, firmware 5.x layout).
// ---------------------------------------------------------------------------

/// Parse the Bluetooth HID input report of Xbox One S / Series controllers.
pub fn bt_parse(data: &[u8]) -> Option<PadState> {
    if data.len() < 16 || data[0] != 0x01 {
        return None;
    }
    let u16_at = |o: usize| u16::from_le_bytes([data[o], data[o + 1]]);
    let mut s = PadState {
        lx: axis_from_u16(u16_at(1)),
        ly: axis_from_u16(u16_at(3)).saturating_neg(),
        rx: axis_from_u16(u16_at(5)),
        ry: axis_from_u16(u16_at(7)).saturating_neg(),
        lt: trigger_from(u16_at(9) as u32 & 0x3FF, 1023),
        rt: trigger_from(u16_at(11) as u32 & 0x3FF, 1023),
        ..Default::default()
    };
    let hat = data[13];
    if (1..=8).contains(&hat) {
        s.buttons = hat_to_dpad(hat - 1);
    }
    let b0 = data[14];
    let b1 = data[15];
    s.buttons.set(Buttons::SOUTH, b0 & 0x01 != 0);
    s.buttons.set(Buttons::EAST, b0 & 0x02 != 0);
    s.buttons.set(Buttons::WEST, b0 & 0x08 != 0);
    s.buttons.set(Buttons::NORTH, b0 & 0x10 != 0);
    s.buttons.set(Buttons::L1, b0 & 0x40 != 0);
    s.buttons.set(Buttons::R1, b0 & 0x80 != 0);
    s.buttons.set(Buttons::SELECT, b1 & 0x04 != 0);
    s.buttons.set(Buttons::START, b1 & 0x08 != 0);
    s.buttons.set(Buttons::GUIDE, b1 & 0x10 != 0);
    s.buttons.set(Buttons::L3, b1 & 0x20 != 0);
    s.buttons.set(Buttons::R3, b1 & 0x40 != 0);
    if data.len() >= 17 {
        s.buttons.set(Buttons::CAPTURE, data[16] & 0x01 != 0);
    }
    Some(s)
}

/// Encode the Bluetooth HID input report `0x01` (inverse of [`bt_parse`];
/// matches [`crate::descriptors::XBOX_BT`]).
pub fn bt_encode(s: &PadState) -> [u8; 17] {
    let mut r = [0u8; 17];
    r[0] = 0x01;
    let put = |r: &mut [u8; 17], o: usize, v: u16| r[o..o + 2].copy_from_slice(&v.to_le_bytes());
    put(&mut r, 1, axis_to_u16(s.lx));
    put(&mut r, 3, axis_to_u16(s.ly.saturating_neg()));
    put(&mut r, 5, axis_to_u16(s.rx));
    put(&mut r, 7, axis_to_u16(s.ry.saturating_neg()));
    put(&mut r, 9, trigger_to(s.lt, 1023) as u16);
    put(&mut r, 11, trigger_to(s.rt, 1023) as u16);
    let hat = dpad_to_hat(s.buttons);
    r[13] = if hat < 8 { hat + 1 } else { 0 };
    let b = |x: Buttons, bit: u8| if s.buttons.contains(x) { 1u8 << bit } else { 0 };
    r[14] = b(Buttons::SOUTH, 0)
        | b(Buttons::EAST, 1)
        | b(Buttons::WEST, 3)
        | b(Buttons::NORTH, 4)
        | b(Buttons::L1, 6)
        | b(Buttons::R1, 7);
    r[15] = b(Buttons::SELECT, 2) | b(Buttons::START, 3) | b(Buttons::GUIDE, 4) | b(Buttons::L3, 5) | b(Buttons::R3, 6);
    r[16] = b(Buttons::CAPTURE, 0);
    r
}

/// Host → pad Bluetooth rumble report `0x03`
/// (`03 enable lt% rt% strong% weak% duration delay repeat`).
pub fn bt_parse_output(data: &[u8]) -> Vec<Feedback> {
    let [0x03, enable, lt, rt, strong, weak, ..] = data else { return Vec::new() };
    let from_pct = |p: u8| ((p.min(100) as u32 * 255 + 50) / 100) as u8;
    let on = |bit: u8, v: u8| if enable & bit != 0 { from_pct(v) } else { 0 };
    vec![
        Feedback::Rumble { strong: on(0x02, *strong), weak: on(0x01, *weak) },
        Feedback::TriggerRumble { left: on(0x08, *lt), right: on(0x04, *rt) },
    ]
}

/// Bluetooth rumble output report (`0x03`) for a physical Xbox pad.
pub fn bt_rumble(strong: u8, weak: u8, left_trigger: u8, right_trigger: u8) -> [u8; 9] {
    let pct = |v: u8| ((v as u32 * 100 + 127) / 255) as u8;
    [0x03, 0x0F, pct(left_trigger), pct(right_trigger), pct(strong), pct(weak), 0xFF, 0x00, 0x00]
}

#[cfg(test)]
mod bt_tests {
    use super::*;

    #[test]
    fn bt_encode_round_trips_through_bt_parse() {
        let s = PadState {
            buttons: Buttons::SOUTH
                | Buttons::NORTH
                | Buttons::DPAD_DOWN
                | Buttons::DPAD_LEFT
                | Buttons::GUIDE
                | Buttons::CAPTURE,
            lx: -20000,
            ly: 12345,
            rx: 32767,
            ry: -32768,
            lt: 65535,
            rt: 0,
            ..Default::default()
        };
        let back = bt_parse(&bt_encode(&s)).unwrap();
        assert_eq!(back.buttons, s.buttons);
        assert!((back.lx - s.lx).abs() <= 1 && (back.ly - s.ly).abs() <= 1);
        assert_eq!((back.lt, back.rt), (65535, 0));
        let fb = bt_parse_output(&bt_rumble(255, 128, 0, 0));
        assert_eq!(fb[0], Feedback::Rumble { strong: 255, weak: 128 });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> PadState {
        PadState {
            buttons: Buttons::SOUTH | Buttons::WEST | Buttons::DPAD_LEFT | Buttons::R1 | Buttons::SELECT | Buttons::L3,
            lx: -1234,
            ly: 30000,
            rx: 32767,
            ry: -32768,
            lt: 65535,
            rt: trigger_from(511, 1023),
            ..Default::default()
        }
    }

    #[test]
    fn x360_round_trip() {
        let mut s = sample();
        s.buttons |= Buttons::GUIDE;
        let back = x360_parse(&x360_encode(&s)).unwrap();
        assert_eq!(back.buttons, s.buttons);
        assert_eq!((back.lx, back.ly, back.rx, back.ry), (s.lx, s.ly, s.rx, s.ry));
        assert_eq!(back.lt, 65535);
        assert_eq!(x360_parse_output(&x360_rumble(9, 8)), Some(Feedback::Rumble { strong: 9, weak: 8 }));
    }

    #[test]
    fn gip_round_trip_with_guide() {
        let mut s = sample();
        s.buttons |= Buttons::GUIDE;
        let mut enc = GipEncoder::default();
        let mut back = PadState::default();
        assert!(gip_parse(&enc.input(&s), &mut back));
        assert!(gip_parse(&enc.guide(&s).unwrap(), &mut back));
        assert!(enc.guide(&s).is_none(), "guide only sent on change");
        assert_eq!(back.buttons, s.buttons);
        assert_eq!((back.lx, back.ry), (s.lx, s.ry));
        assert!((back.rt as i32 - s.rt as i32).abs() < 70);
        let fb = gip_parse_output(&enc.rumble(255, 128, 0, 0));
        assert_eq!(fb[0], Feedback::Rumble { strong: 255, weak: 128 });
    }

    #[test]
    fn bluetooth_report() {
        let mut r = [0u8; 17];
        r[0] = 0x01;
        r[1..3].copy_from_slice(&65535u16.to_le_bytes());
        r[3..5].copy_from_slice(&0u16.to_le_bytes());
        r[5..7].copy_from_slice(&32768u16.to_le_bytes());
        r[7..9].copy_from_slice(&32768u16.to_le_bytes());
        r[9..11].copy_from_slice(&1023u16.to_le_bytes());
        r[13] = 1; // up
        r[14] = 0x01 | 0x80; // A, RB
        r[15] = 0x10; // Xbox
        let s = bt_parse(&r).unwrap();
        assert_eq!(s.lx, 32767);
        assert_eq!(s.ly, 32767, "HID Y 0 = up");
        assert_eq!(s.lt, 65535);
        assert!(s.pressed(Buttons::SOUTH | Buttons::R1 | Buttons::GUIDE | Buttons::DPAD_UP));
    }
}
