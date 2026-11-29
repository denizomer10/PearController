//! Universal pad state shared by every input parser and output encoder.
//!
//! Buttons use *positional* names (south/east/west/north) so that layout
//! conversions are explicit: an Xbox `A`, a PlayStation `Cross` and a
//! Nintendo `B` are all [`Buttons::SOUTH`]. Profiles decide whether labels
//! or positions are preserved when converting between families.

use std::ops::{BitAnd, BitOr, BitOrAssign, Not};

/// Pressed-button bit set.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct Buttons(pub u32);

impl Buttons {
    pub const NONE: Self = Self(0);
    /// Xbox A · PlayStation Cross · Nintendo B
    pub const SOUTH: Self = Self(1 << 0);
    /// Xbox B · PlayStation Circle · Nintendo A
    pub const EAST: Self = Self(1 << 1);
    /// Xbox X · PlayStation Square · Nintendo Y
    pub const WEST: Self = Self(1 << 2);
    /// Xbox Y · PlayStation Triangle · Nintendo X
    pub const NORTH: Self = Self(1 << 3);
    /// LB · L1 · L
    pub const L1: Self = Self(1 << 4);
    /// RB · R1 · R
    pub const R1: Self = Self(1 << 5);
    /// Left stick click
    pub const L3: Self = Self(1 << 6);
    /// Right stick click
    pub const R3: Self = Self(1 << 7);
    pub const DPAD_UP: Self = Self(1 << 8);
    pub const DPAD_DOWN: Self = Self(1 << 9);
    pub const DPAD_LEFT: Self = Self(1 << 10);
    pub const DPAD_RIGHT: Self = Self(1 << 11);
    /// Menu · Options · Plus
    pub const START: Self = Self(1 << 12);
    /// View · Create/Share · Minus
    pub const SELECT: Self = Self(1 << 13);
    /// Xbox · PS · Home
    pub const GUIDE: Self = Self(1 << 14);
    /// Share (Series) · Capture · DualSense mute
    pub const CAPTURE: Self = Self(1 << 15);
    /// DualSense / DS4 touchpad click
    pub const TOUCHPAD: Self = Self(1 << 16);
    /// Digital L2 / ZL (set from the analog value when a pad lacks it)
    pub const L2: Self = Self(1 << 17);
    /// Digital R2 / ZR
    pub const R2: Self = Self(1 << 18);
    /// Back paddles: Elite P1..P4, Edge back buttons, Joy-Con 2 GL/GR, SL/SR
    pub const PADDLE1: Self = Self(1 << 19);
    pub const PADDLE2: Self = Self(1 << 20);
    pub const PADDLE3: Self = Self(1 << 21);
    pub const PADDLE4: Self = Self(1 << 22);
    /// Joy-Con 2 `C` button, DualSense Edge Fn buttons
    pub const EXTRA: Self = Self(1 << 23);

    /// Number of defined button bits.
    pub const COUNT: usize = 24;

    pub const ALL_NAMED: [(Self, &'static str); Self::COUNT] = [
        (Self::SOUTH, "south"),
        (Self::EAST, "east"),
        (Self::WEST, "west"),
        (Self::NORTH, "north"),
        (Self::L1, "l1"),
        (Self::R1, "r1"),
        (Self::L3, "l3"),
        (Self::R3, "r3"),
        (Self::DPAD_UP, "dpad_up"),
        (Self::DPAD_DOWN, "dpad_down"),
        (Self::DPAD_LEFT, "dpad_left"),
        (Self::DPAD_RIGHT, "dpad_right"),
        (Self::START, "start"),
        (Self::SELECT, "select"),
        (Self::GUIDE, "guide"),
        (Self::CAPTURE, "capture"),
        (Self::TOUCHPAD, "touchpad"),
        (Self::L2, "l2"),
        (Self::R2, "r2"),
        (Self::PADDLE1, "paddle1"),
        (Self::PADDLE2, "paddle2"),
        (Self::PADDLE3, "paddle3"),
        (Self::PADDLE4, "paddle4"),
        (Self::EXTRA, "extra"),
    ];

    #[inline]
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    #[inline]
    pub const fn any(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }

    #[inline]
    pub fn set(&mut self, flag: Self, on: bool) {
        if on {
            self.0 |= flag.0;
        } else {
            self.0 &= !flag.0;
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL_NAMED.iter().find(|(_, n)| *n == name).map(|(b, _)| *b)
    }

    pub fn name(self) -> Option<&'static str> {
        Self::ALL_NAMED.iter().find(|(b, _)| *b == self).map(|(_, n)| *n)
    }

    /// Index of a single-bit flag (0..COUNT).
    pub fn index(self) -> Option<usize> {
        (self.0.count_ones() == 1).then(|| self.0.trailing_zeros() as usize).filter(|&i| i < Self::COUNT)
    }

    /// Iterate the set single-bit flags.
    pub fn iter(self) -> impl Iterator<Item = Self> {
        (0..Self::COUNT as u32).map(|i| Self(1 << i)).filter(move |b| self.contains(*b))
    }
}

impl BitOr for Buttons {
    type Output = Self;
    #[inline]
    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for Buttons {
    #[inline]
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl BitAnd for Buttons {
    type Output = Self;
    #[inline]
    fn bitand(self, rhs: Self) -> Self {
        Self(self.0 & rhs.0)
    }
}

impl Not for Buttons {
    type Output = Self;
    #[inline]
    fn not(self) -> Self {
        Self(!self.0)
    }
}

/// One touchpad contact (DualSense/DS4 coordinate space: 0..=1919 × 0..=1079).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Touch {
    pub active: bool,
    pub id: u8,
    pub x: u16,
    pub y: u16,
}

/// Motion sensor sample in physical units.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Motion {
    /// Angular velocity in degrees per second (pitch, yaw, roll).
    pub gyro: [f32; 3],
    /// Acceleration in g.
    pub accel: [f32; 3],
}

/// Battery information.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Battery {
    /// 0..=100, `None` when unknown (wired pads without a cell).
    pub percent: Option<u8>,
    pub charging: bool,
}

/// Complete instantaneous state of one pad.
///
/// Sticks are signed 16-bit with **+Y pointing up**; triggers are 0..=65535.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PadState {
    pub buttons: Buttons,
    pub lx: i16,
    pub ly: i16,
    pub rx: i16,
    pub ry: i16,
    pub lt: u16,
    pub rt: u16,
    pub motion: Option<Motion>,
    pub touch: [Touch; 2],
    pub battery: Battery,
    /// Monotonic microseconds when the source report arrived (see [`crate::time`]).
    pub timestamp_us: u64,
}

impl PadState {
    #[inline]
    pub fn pressed(&self, b: Buttons) -> bool {
        self.buttons.contains(b)
    }

    /// Set the digital L2/R2 bits from the analog triggers (threshold 0..=65535).
    pub fn derive_digital_triggers(&mut self, threshold: u16) {
        let (lt, rt) = (self.lt, self.rt);
        self.buttons.set(Buttons::L2, lt >= threshold);
        self.buttons.set(Buttons::R2, rt >= threshold);
    }
}

// ---------------------------------------------------------------------------
// Unit conversions used by every protocol.
// ---------------------------------------------------------------------------

/// `0..=255` (128 = centre) → `i16`.
#[inline]
pub fn axis_from_u8(v: u8) -> i16 {
    (((v as i32) - 128) * 256).clamp(-32768, 32767) as i16
}

/// `i16` → `0..=255` (128 = centre).
#[inline]
pub fn axis_to_u8(v: i16) -> u8 {
    (((v as i32) >> 8) + 128).clamp(0, 255) as u8
}

/// `0..=65535` (32768 = centre) → `i16`.
#[inline]
pub fn axis_from_u16(v: u16) -> i16 {
    ((v as i32) - 32768) as i16
}

#[inline]
pub fn axis_to_u16(v: i16) -> u16 {
    ((v as i32) + 32768) as u16
}

/// Trigger `0..=max` → `0..=65535`.
#[inline]
pub fn trigger_from(v: u32, max: u32) -> u16 {
    if max == 0 {
        return 0;
    }
    ((v.min(max) as u64 * 65535 + (max as u64 / 2)) / max as u64) as u16
}

/// Trigger `0..=65535` → `0..=max`.
#[inline]
pub fn trigger_to(v: u16, max: u32) -> u32 {
    ((v as u64 * max as u64 + 32767) / 65535) as u32
}

/// Centred 12-bit stick value with a calibrated centre and half-range → `i16`.
#[inline]
pub fn axis_from_12bit(raw: u16, center: u16, half_range: u16) -> i16 {
    let d = raw as i32 - center as i32;
    let hr = half_range.max(1) as i32;
    (d * 32767 / hr).clamp(-32768, 32767) as i16
}

/// `i16` → centred 12-bit value (centre 2048, half-range `half_range`).
#[inline]
pub fn axis_to_12bit(v: i16, half_range: u16) -> u16 {
    (2048 + (v as i32) * half_range as i32 / 32767).clamp(0, 4095) as u16
}

/// Decode a PlayStation-style hat nibble (0 = up, clockwise, 8+ = released).
pub fn hat_to_dpad(hat: u8) -> Buttons {
    match hat & 0x0F {
        0 => Buttons::DPAD_UP,
        1 => Buttons::DPAD_UP | Buttons::DPAD_RIGHT,
        2 => Buttons::DPAD_RIGHT,
        3 => Buttons::DPAD_DOWN | Buttons::DPAD_RIGHT,
        4 => Buttons::DPAD_DOWN,
        5 => Buttons::DPAD_DOWN | Buttons::DPAD_LEFT,
        6 => Buttons::DPAD_LEFT,
        7 => Buttons::DPAD_UP | Buttons::DPAD_LEFT,
        _ => Buttons::NONE,
    }
}

/// Encode the d-pad bits as a PlayStation hat nibble.
pub fn dpad_to_hat(b: Buttons) -> u8 {
    let up = b.contains(Buttons::DPAD_UP);
    let down = b.contains(Buttons::DPAD_DOWN);
    let left = b.contains(Buttons::DPAD_LEFT);
    let right = b.contains(Buttons::DPAD_RIGHT);
    match (up && !down, down && !up, left && !right, right && !left) {
        (true, _, false, true) => 1,
        (true, _, true, false) => 7,
        (true, _, _, _) => 0,
        (_, true, false, true) => 3,
        (_, true, true, false) => 5,
        (_, true, _, _) => 4,
        (_, _, _, true) => 2,
        (_, _, true, _) => 6,
        _ => 8,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn axis_round_trips() {
        for v in [0u8, 1, 127, 128, 129, 254, 255] {
            assert_eq!(axis_to_u8(axis_from_u8(v)), v);
        }
        assert_eq!(axis_from_u16(32768), 0);
        assert_eq!(axis_to_u16(i16::MIN), 0);
        assert_eq!(axis_to_u16(i16::MAX), 65535);
        assert_eq!(trigger_from(255, 255), 65535);
        assert_eq!(trigger_to(65535, 1023), 1023);
        assert_eq!(trigger_to(trigger_from(512, 1023), 1023), 512);
    }

    #[test]
    fn hat_round_trips() {
        for h in 0..=8u8 {
            assert_eq!(dpad_to_hat(hat_to_dpad(h)), h);
        }
    }

    #[test]
    fn twelve_bit_axis() {
        assert_eq!(axis_from_12bit(2048, 2048, 1600), 0);
        assert_eq!(axis_from_12bit(2048 + 1600, 2048, 1600), 32767);
        assert_eq!(axis_to_12bit(0, 1600), 2048);
        assert_eq!(axis_to_12bit(32767, 1600), 3648);
    }

    #[test]
    fn button_names() {
        assert_eq!(Buttons::from_name("south"), Some(Buttons::SOUTH));
        assert_eq!(Buttons::R2.name(), Some("r2"));
        assert_eq!(Buttons::PADDLE1.index(), Some(19));
        let b = Buttons::SOUTH | Buttons::GUIDE;
        assert_eq!(b.iter().count(), 2);
    }
}
