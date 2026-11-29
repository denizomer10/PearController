//! Keyboard & mouse → gamepad.
//!
//! Capture backends (in `pc-input`) translate OS key codes to USB HID usage
//! ids ([`KeyCode`]) and report [`KbmEvent`]s. [`KbmMapper`] turns them into a
//! [`PadState`]: keys become buttons, triggers or stick directions; mouse
//! motion becomes a stick through a velocity model (smoothing, curve and an
//! anti-dead-zone that skips the game's own inner dead zone).
//!
//! Mouse buttons and the wheel use pseudo codes above the HID keyboard range
//! so every input can be bound the same way.

use crate::pad::{Buttons, PadState};
use crate::profile::StickTarget;

/// USB HID keyboard usage id (page 0x07), or a mouse pseudo code (`0xF0..`).
pub type KeyCode = u8;

pub mod keys {
    use super::KeyCode;
    pub const A: KeyCode = 0x04;
    pub const B: KeyCode = 0x05;
    pub const C: KeyCode = 0x06;
    pub const D: KeyCode = 0x07;
    pub const E: KeyCode = 0x08;
    pub const F: KeyCode = 0x09;
    pub const G: KeyCode = 0x0A;
    pub const M: KeyCode = 0x10;
    pub const Q: KeyCode = 0x14;
    pub const R: KeyCode = 0x15;
    pub const S: KeyCode = 0x16;
    pub const V: KeyCode = 0x19;
    pub const W: KeyCode = 0x1A;
    pub const N1: KeyCode = 0x1E;
    pub const ENTER: KeyCode = 0x28;
    pub const ESC: KeyCode = 0x29;
    pub const BACKSPACE: KeyCode = 0x2A;
    pub const TAB: KeyCode = 0x2B;
    pub const SPACE: KeyCode = 0x2C;
    pub const CAPS: KeyCode = 0x39;
    pub const F1: KeyCode = 0x3A;
    pub const F8: KeyCode = 0x41;
    pub const F12: KeyCode = 0x45;
    pub const RIGHT: KeyCode = 0x4F;
    pub const LEFT: KeyCode = 0x50;
    pub const DOWN: KeyCode = 0x51;
    pub const UP: KeyCode = 0x52;
    pub const LCTRL: KeyCode = 0xE0;
    pub const LSHIFT: KeyCode = 0xE1;
    pub const LALT: KeyCode = 0xE2;
    pub const LMETA: KeyCode = 0xE3;
    pub const RCTRL: KeyCode = 0xE4;
    pub const RSHIFT: KeyCode = 0xE5;
    pub const RALT: KeyCode = 0xE6;
    pub const RMETA: KeyCode = 0xE7;
    pub const MOUSE_LEFT: KeyCode = 0xF0;
    pub const MOUSE_RIGHT: KeyCode = 0xF1;
    pub const MOUSE_MIDDLE: KeyCode = 0xF2;
    pub const MOUSE_BACK: KeyCode = 0xF3;
    pub const MOUSE_FORWARD: KeyCode = 0xF4;
    pub const WHEEL_UP: KeyCode = 0xF5;
    pub const WHEEL_DOWN: KeyCode = 0xF6;
}

/// Name of a key as used in the settings file (`None` if unnamed).
pub fn key_name(code: KeyCode) -> Option<String> {
    use keys::*;
    Some(match code {
        0x04..=0x1D => ((b'a' + (code - 0x04)) as char).to_string(),
        0x1E..=0x26 => ((b'1' + (code - 0x1E)) as char).to_string(),
        0x27 => "0".into(),
        0x3A..=0x45 => format!("f{}", code - 0x39),
        _ => match code {
            ENTER => "enter",
            ESC => "esc",
            BACKSPACE => "backspace",
            TAB => "tab",
            SPACE => "space",
            CAPS => "caps",
            RIGHT => "right",
            LEFT => "left",
            DOWN => "down",
            UP => "up",
            LCTRL => "lctrl",
            LSHIFT => "lshift",
            LALT => "lalt",
            LMETA => "lmeta",
            RCTRL => "rctrl",
            RSHIFT => "rshift",
            RALT => "ralt",
            RMETA => "rmeta",
            MOUSE_LEFT => "mouse_left",
            MOUSE_RIGHT => "mouse_right",
            MOUSE_MIDDLE => "mouse_middle",
            MOUSE_BACK => "mouse_back",
            MOUSE_FORWARD => "mouse_forward",
            WHEEL_UP => "wheel_up",
            WHEEL_DOWN => "wheel_down",
            _ => return None,
        }
        .into(),
    })
}

pub fn key_from_name(name: &str) -> Option<KeyCode> {
    let name = name.trim().to_ascii_lowercase();
    (0u8..=0xFF).find(|&c| key_name(c).as_deref() == Some(name.as_str()))
}

/// Windows virtual-key code → HID usage.
pub fn from_windows_vk(vk: u32) -> Option<KeyCode> {
    use keys::*;
    Some(match vk {
        0x41..=0x5A => 0x04 + (vk - 0x41) as u8,
        0x31..=0x39 => 0x1E + (vk - 0x31) as u8,
        0x30 => 0x27,
        0x70..=0x7B => F1 + (vk - 0x70) as u8,
        0x0D => ENTER,
        0x1B => ESC,
        0x08 => BACKSPACE,
        0x09 => TAB,
        0x20 => SPACE,
        0x14 => CAPS,
        0x25 => LEFT,
        0x26 => UP,
        0x27 => RIGHT,
        0x28 => DOWN,
        0xA0 | 0x10 => LSHIFT,
        0xA1 => RSHIFT,
        0xA2 | 0x11 => LCTRL,
        0xA3 => RCTRL,
        0xA4 | 0x12 => LALT,
        0xA5 => RALT,
        0x5B => LMETA,
        0x5C => RMETA,
        _ => return None,
    })
}

/// macOS virtual key code (`kVK_*`) → HID usage.
pub fn from_mac_keycode(kc: u16) -> Option<KeyCode> {
    use keys::*;
    const LETTERS: [(u16, u8); 26] = [
        (0x00, b'a'),
        (0x0B, b'b'),
        (0x08, b'c'),
        (0x02, b'd'),
        (0x0E, b'e'),
        (0x03, b'f'),
        (0x05, b'g'),
        (0x04, b'h'),
        (0x22, b'i'),
        (0x26, b'j'),
        (0x28, b'k'),
        (0x25, b'l'),
        (0x2E, b'm'),
        (0x2D, b'n'),
        (0x1F, b'o'),
        (0x23, b'p'),
        (0x0C, b'q'),
        (0x0F, b'r'),
        (0x01, b's'),
        (0x11, b't'),
        (0x20, b'u'),
        (0x09, b'v'),
        (0x0D, b'w'),
        (0x07, b'x'),
        (0x10, b'y'),
        (0x06, b'z'),
    ];
    if let Some(&(_, ch)) = LETTERS.iter().find(|(k, _)| *k == kc) {
        return Some(0x04 + (ch - b'a'));
    }
    const DIGITS: [u16; 10] = [0x1D, 0x12, 0x13, 0x14, 0x15, 0x17, 0x16, 0x1A, 0x1C, 0x19];
    if let Some(d) = DIGITS.iter().position(|&k| k == kc) {
        return Some(if d == 0 { 0x27 } else { 0x1E + d as u8 - 1 });
    }
    const FKEYS: [u16; 12] = [0x7A, 0x78, 0x63, 0x76, 0x60, 0x61, 0x62, 0x64, 0x65, 0x6D, 0x67, 0x6F];
    if let Some(f) = FKEYS.iter().position(|&k| k == kc) {
        return Some(F1 + f as u8);
    }
    Some(match kc {
        0x24 => ENTER,
        0x35 => ESC,
        0x33 => BACKSPACE,
        0x30 => TAB,
        0x31 => SPACE,
        0x39 => CAPS,
        0x7B => LEFT,
        0x7C => RIGHT,
        0x7D => DOWN,
        0x7E => UP,
        0x38 => LSHIFT,
        0x3C => RSHIFT,
        0x3B => LCTRL,
        0x3E => RCTRL,
        0x3A => LALT,
        0x3D => RALT,
        0x37 => LMETA,
        0x36 => RMETA,
        _ => return None,
    })
}

/// Linux evdev `KEY_*`/`BTN_*` code → HID usage.
pub fn from_linux_key(code: u16) -> Option<KeyCode> {
    use keys::*;
    const ROW_Q: [u8; 10] = *b"qwertyuiop";
    const ROW_A: [u8; 9] = *b"asdfghjkl";
    const ROW_Z: [u8; 7] = *b"zxcvbnm";
    let letter = |c: u8| 0x04 + (c - b'a');
    Some(match code {
        2..=10 => 0x1E + (code - 2) as u8,
        11 => 0x27,
        16..=25 => letter(ROW_Q[(code - 16) as usize]),
        30..=38 => letter(ROW_A[(code - 30) as usize]),
        44..=50 => letter(ROW_Z[(code - 44) as usize]),
        59..=68 => F1 + (code - 59) as u8,
        87 => F1 + 10,
        88 => F12,
        1 => ESC,
        14 => BACKSPACE,
        15 => TAB,
        28 => ENTER,
        57 => SPACE,
        58 => CAPS,
        103 => UP,
        105 => LEFT,
        106 => RIGHT,
        108 => DOWN,
        29 => LCTRL,
        42 => LSHIFT,
        56 => LALT,
        125 => LMETA,
        97 => RCTRL,
        54 => RSHIFT,
        100 => RALT,
        126 => RMETA,
        0x110 => MOUSE_LEFT,
        0x111 => MOUSE_RIGHT,
        0x112 => MOUSE_MIDDLE,
        0x113 => MOUSE_BACK,
        0x114 => MOUSE_FORWARD,
        _ => return None,
    })
}

/// Raw keyboard/mouse input from a capture backend.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KbmEvent {
    /// Key or mouse button (see [`keys`]).
    Key { code: KeyCode, down: bool },
    /// Relative mouse motion in counts (+y = down, as reported by mice).
    MouseMove { dx: i32, dy: i32 },
    /// Wheel notches (+ = away from the user).
    Wheel { delta: i32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    Up,
    Down,
    Left,
    Right,
}

/// What a key does on the virtual pad.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BindTarget {
    Buttons(Buttons),
    LeftTrigger,
    RightTrigger,
    Stick(StickTarget, Dir),
    /// Scale the keyboard-driven stick down while held.
    Walk,
}

impl BindTarget {
    pub fn name(self) -> String {
        match self {
            Self::Buttons(b) => crate::config::buttons_to_str(b),
            Self::LeftTrigger => "lt".into(),
            Self::RightTrigger => "rt".into(),
            Self::Walk => "walk".into(),
            Self::Stick(s, d) => format!(
                "{}_{}",
                if s == StickTarget::Left { "left" } else { "right" },
                match d {
                    Dir::Up => "up",
                    Dir::Down => "down",
                    Dir::Left => "left",
                    Dir::Right => "right",
                }
            ),
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim().to_ascii_lowercase();
        Some(match s.as_str() {
            "lt" => Self::LeftTrigger,
            "rt" => Self::RightTrigger,
            "walk" => Self::Walk,
            _ => {
                if let Some((stick, dir)) = s.split_once('_') {
                    let stick = match stick {
                        "left" => Some(StickTarget::Left),
                        "right" => Some(StickTarget::Right),
                        _ => None,
                    };
                    let dir = match dir {
                        "up" => Some(Dir::Up),
                        "down" => Some(Dir::Down),
                        "left" => Some(Dir::Left),
                        "right" => Some(Dir::Right),
                        _ => None,
                    };
                    if let (Some(stick), Some(dir)) = (stick, dir) {
                        return Some(Self::Stick(stick, dir));
                    }
                }
                Self::Buttons(crate::config::buttons_from_str(&s)?)
            }
        })
    }
}

/// Keyboard & mouse settings (`[kbm]` in the settings file).
#[derive(Clone, Debug, PartialEq)]
pub struct KbmProfile {
    /// Capture is available (toggled at run time with `toggle_key`).
    pub enabled: bool,
    /// Starts/stops capturing; never forwarded to the pad.
    pub toggle_key: KeyCode,
    pub binds: Vec<(KeyCode, BindTarget)>,
    /// Stick moved by the mouse (`None` = mouse unused).
    pub mouse_stick: Option<StickTarget>,
    /// Multiplier; 1.0 = 1500 counts/s for full deflection.
    pub mouse_sensitivity: f32,
    /// Response exponent (<1 = faster start, >1 = finer aim).
    pub mouse_curve: f32,
    /// Minimum deflection once the mouse moves, to skip the game's dead zone.
    pub mouse_anti_deadzone: f32,
    /// Velocity smoothing time constant (ms).
    pub mouse_smoothing_ms: f32,
    /// Keyboard stick deflection while `Walk` is held.
    pub walk_scale: f32,
}

impl Default for KbmProfile {
    fn default() -> Self {
        use keys::*;
        use BindTarget as T;
        let b = T::Buttons;
        let binds = vec![
            (W, T::Stick(StickTarget::Left, Dir::Up)),
            (S, T::Stick(StickTarget::Left, Dir::Down)),
            (A, T::Stick(StickTarget::Left, Dir::Left)),
            (D, T::Stick(StickTarget::Left, Dir::Right)),
            (SPACE, b(Buttons::SOUTH)),
            (LCTRL, b(Buttons::EAST)),
            (C, b(Buttons::EAST)),
            (R, b(Buttons::WEST)),
            (E, b(Buttons::WEST)),
            (N1, b(Buttons::NORTH)),
            (WHEEL_UP, b(Buttons::NORTH)),
            (WHEEL_DOWN, b(Buttons::NORTH)),
            (Q, b(Buttons::L1)),
            (G, b(Buttons::R1)),
            (LSHIFT, b(Buttons::L3)),
            (V, b(Buttons::R3)),
            (MOUSE_MIDDLE, b(Buttons::R3)),
            (MOUSE_LEFT, T::RightTrigger),
            (MOUSE_RIGHT, T::LeftTrigger),
            (TAB, b(Buttons::SELECT)),
            (M, b(Buttons::SELECT)),
            (ESC, b(Buttons::START)),
            (ENTER, b(Buttons::START)),
            (UP, b(Buttons::DPAD_UP)),
            (DOWN, b(Buttons::DPAD_DOWN)),
            (LEFT, b(Buttons::DPAD_LEFT)),
            (RIGHT, b(Buttons::DPAD_RIGHT)),
            (MOUSE_BACK, b(Buttons::DPAD_LEFT)),
            (MOUSE_FORWARD, b(Buttons::DPAD_RIGHT)),
            (LALT, T::Walk),
        ];
        Self {
            enabled: false,
            toggle_key: F8,
            binds,
            mouse_stick: Some(StickTarget::Right),
            mouse_sensitivity: 1.0,
            mouse_curve: 1.0,
            mouse_anti_deadzone: 0.18,
            mouse_smoothing_ms: 10.0,
            walk_scale: 0.45,
        }
    }
}

/// Wheel notches are held as a button press for this long.
const WHEEL_PULSE_US: u64 = 60_000;
/// Counts per second for full deflection at sensitivity 1.0.
const FULL_SPEED: f32 = 1500.0;

/// Stateful keyboard & mouse → pad mapper.
#[derive(Clone, Debug)]
pub struct KbmMapper {
    profile: KbmProfile,
    /// Bound target per key code (fast path, rebuilt from the profile).
    table: Vec<Vec<BindTarget>>,
    down: [bool; 256],
    acc: (f32, f32),
    vel: (f32, f32),
    wheel_until: [u64; 2],
    last_tick_us: u64,
}

impl KbmMapper {
    pub fn new(profile: KbmProfile) -> Self {
        let mut table = vec![Vec::new(); 256];
        for (k, t) in &profile.binds {
            table[*k as usize].push(*t);
        }
        Self {
            profile,
            table,
            down: [false; 256],
            acc: (0.0, 0.0),
            vel: (0.0, 0.0),
            wheel_until: [0; 2],
            last_tick_us: 0,
        }
    }

    pub fn profile(&self) -> &KbmProfile {
        &self.profile
    }

    /// Forget held keys and motion (capture switched off).
    pub fn reset(&mut self) {
        self.down = [false; 256];
        self.acc = (0.0, 0.0);
        self.vel = (0.0, 0.0);
        self.wheel_until = [0; 2];
    }

    pub fn event(&mut self, ev: KbmEvent, now_us: u64) {
        match ev {
            KbmEvent::Key { code, down } => self.down[code as usize] = down,
            KbmEvent::MouseMove { dx, dy } => {
                self.acc.0 += dx as f32;
                self.acc.1 += dy as f32;
            }
            KbmEvent::Wheel { delta } if delta != 0 => {
                self.wheel_until[usize::from(delta < 0)] = now_us + WHEEL_PULSE_US;
            }
            KbmEvent::Wheel { .. } => {}
        }
    }

    fn held(&self, code: usize, now_us: u64) -> bool {
        match code as u8 {
            keys::WHEEL_UP => now_us < self.wheel_until[0],
            keys::WHEEL_DOWN => now_us < self.wheel_until[1],
            _ => self.down[code],
        }
    }

    /// Advance the mouse model to `now_us` and produce the pad state.
    pub fn tick(&mut self, now_us: u64) -> PadState {
        let mut buttons = Buttons::NONE;
        let (mut lt, mut rt) = (0u16, 0u16);
        let mut sticks = [[0f32; 2]; 2];
        let mut walk = false;
        for (code, targets) in self.table.iter().enumerate() {
            if targets.is_empty() || !self.held(code, now_us) {
                continue;
            }
            for t in targets {
                match *t {
                    BindTarget::Buttons(b) => buttons |= b,
                    BindTarget::LeftTrigger => lt = u16::MAX,
                    BindTarget::RightTrigger => rt = u16::MAX,
                    BindTarget::Walk => walk = true,
                    BindTarget::Stick(s, d) => {
                        let v = &mut sticks[usize::from(s == StickTarget::Right)];
                        match d {
                            Dir::Up => v[1] += 1.0,
                            Dir::Down => v[1] -= 1.0,
                            Dir::Left => v[0] -= 1.0,
                            Dir::Right => v[0] += 1.0,
                        }
                    }
                }
            }
        }
        // Keyboard sticks: unit circle (diagonals are not faster), optional walk.
        for v in &mut sticks {
            let m = (v[0] * v[0] + v[1] * v[1]).sqrt();
            let scale = if m > 1.0 { 1.0 / m } else { 1.0 } * if walk { self.profile.walk_scale } else { 1.0 };
            v[0] *= scale;
            v[1] *= scale;
        }
        // Mouse velocity with exponential smoothing.
        let dt_us =
            if self.last_tick_us == 0 { 1000 } else { now_us.saturating_sub(self.last_tick_us).clamp(1, 100_000) };
        self.last_tick_us = now_us;
        let dt = dt_us as f32 / 1e6;
        let raw = (self.acc.0 / dt, self.acc.1 / dt);
        self.acc = (0.0, 0.0);
        let tau = (self.profile.mouse_smoothing_ms.max(0.0) / 1000.0).max(1e-6);
        let a = 1.0 - (-dt / tau).exp();
        self.vel.0 += (raw.0 - self.vel.0) * a;
        self.vel.1 += (raw.1 - self.vel.1) * a;
        if let Some(target) = self.profile.mouse_stick {
            let k = self.profile.mouse_sensitivity.max(0.0) / FULL_SPEED;
            let (x, y) = (self.vel.0 * k, -self.vel.1 * k);
            let m = (x * x + y * y).sqrt();
            if m > 0.002 {
                let ad = self.profile.mouse_anti_deadzone.clamp(0.0, 0.9);
                let out = ad + (1.0 - ad) * m.min(1.0).powf(self.profile.mouse_curve.clamp(0.2, 4.0));
                let v = &mut sticks[usize::from(target == StickTarget::Right)];
                v[0] += x / m * out;
                v[1] += y / m * out;
            } else if m < 1e-4 {
                self.vel = (0.0, 0.0);
            }
        }
        let axis = |f: f32| (f.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        if lt > 0 {
            buttons |= Buttons::L2;
        }
        if rt > 0 {
            buttons |= Buttons::R2;
        }
        PadState {
            buttons,
            lx: axis(sticks[0][0]),
            ly: axis(sticks[0][1]),
            rx: axis(sticks[1][0]),
            ry: axis(sticks[1][1]),
            lt,
            rt,
            timestamp_us: now_us,
            ..PadState::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mapper() -> KbmMapper {
        KbmMapper::new(KbmProfile::default())
    }

    #[test]
    fn wasd_is_normalised() {
        let mut m = mapper();
        m.event(KbmEvent::Key { code: keys::W, down: true }, 0);
        m.event(KbmEvent::Key { code: keys::D, down: true }, 0);
        let s = m.tick(1000);
        assert!((s.lx as i32 - 23170).abs() < 3 && (s.ly as i32 - 23170).abs() < 3, "{s:?}");
        m.event(KbmEvent::Key { code: keys::LALT, down: true }, 1000);
        let s = m.tick(2000);
        assert!(s.lx < 11000 && s.lx > 9000);
    }

    #[test]
    fn mouse_moves_right_stick_and_decays() {
        let mut m = mapper();
        m.tick(1000);
        let mut t = 1000;
        for _ in 0..20 {
            t += 1000;
            m.event(KbmEvent::MouseMove { dx: 1, dy: -1 }, t);
            m.tick(t);
        }
        let s = m.tick(t + 1000);
        assert!(s.rx > 6000 && s.ry > 6000, "{s:?}");
        for _ in 0..200 {
            t += 1000;
            m.tick(t);
        }
        let s = m.tick(t + 1000);
        assert_eq!((s.rx, s.ry), (0, 0));
    }

    #[test]
    fn triggers_wheel_and_buttons() {
        let mut m = mapper();
        m.event(KbmEvent::Key { code: keys::MOUSE_LEFT, down: true }, 0);
        m.event(KbmEvent::Key { code: keys::SPACE, down: true }, 0);
        m.event(KbmEvent::Wheel { delta: 1 }, 0);
        let s = m.tick(1000);
        assert_eq!(s.rt, u16::MAX);
        assert!(s.buttons.contains(Buttons::SOUTH | Buttons::R2 | Buttons::NORTH));
        let s = m.tick(WHEEL_PULSE_US + 10);
        assert!(!s.buttons.contains(Buttons::NORTH));
    }

    #[test]
    fn key_tables_agree() {
        assert_eq!(from_windows_vk(0x57), Some(keys::W));
        assert_eq!(from_mac_keycode(0x0D), Some(keys::W));
        assert_eq!(from_linux_key(17), Some(keys::W));
        assert_eq!(from_mac_keycode(0x12), Some(keys::N1));
        assert_eq!(from_linux_key(2), Some(keys::N1));
        assert_eq!(from_mac_keycode(0x64), Some(keys::F8));
        assert_eq!(from_linux_key(66), Some(keys::F8));
        assert_eq!(from_windows_vk(0x77), Some(keys::F8));
        assert_eq!(key_from_name("mouse_left"), Some(keys::MOUSE_LEFT));
        assert_eq!(key_name(keys::F8).as_deref(), Some("f8"));
        for t in ["left_up", "rt", "walk", "south", "dpad_left"] {
            assert_eq!(BindTarget::parse(t).unwrap().name(), t);
        }
    }
}
