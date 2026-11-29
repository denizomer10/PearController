//! Device families, emulation targets and the mapping profile engine.

use crate::pad::{Buttons, Motion, PadState};

/// Button-label family of a pad.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Family {
    Xbox,
    PlayStation,
    Nintendo,
    Generic,
}

/// Physical controller models PearController reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DeviceKind {
    Xbox360,
    XboxOne,
    XboxSeries,
    XboxElite2,
    DualShock4,
    DualSense,
    DualSenseEdge,
    SwitchPro,
    JoyConLeft,
    JoyConRight,
    JoyConPair,
    Switch2Pro,
    Switch2JoyConLeft,
    Switch2JoyConRight,
    Switch2JoyConPair,
    Switch2GameCube,
    /// Keyboard and mouse captured by PearController.
    KeyboardMouse,
    Generic,
}

impl DeviceKind {
    pub fn family(self) -> Family {
        use DeviceKind::*;
        match self {
            Xbox360 | XboxOne | XboxSeries | XboxElite2 => Family::Xbox,
            DualShock4 | DualSense | DualSenseEdge => Family::PlayStation,
            SwitchPro | JoyConLeft | JoyConRight | JoyConPair | Switch2Pro | Switch2JoyConLeft | Switch2JoyConRight
            | Switch2JoyConPair | Switch2GameCube => Family::Nintendo,
            KeyboardMouse | Generic => Family::Generic,
        }
    }

    pub fn display_name(self) -> &'static str {
        use DeviceKind::*;
        match self {
            Xbox360 => "Xbox 360 Controller",
            XboxOne => "Xbox One Controller",
            XboxSeries => "Xbox Series X|S Controller",
            XboxElite2 => "Xbox Elite Series 2",
            DualShock4 => "DualShock 4",
            DualSense => "DualSense",
            DualSenseEdge => "DualSense Edge",
            SwitchPro => "Switch Pro Controller",
            JoyConLeft => "Joy-Con (L)",
            JoyConRight => "Joy-Con (R)",
            JoyConPair => "Joy-Con (L+R)",
            Switch2Pro => "Switch 2 Pro Controller",
            Switch2JoyConLeft => "Joy-Con 2 (L)",
            Switch2JoyConRight => "Joy-Con 2 (R)",
            Switch2JoyConPair => "Joy-Con 2 (L+R)",
            Switch2GameCube => "Switch 2 GameCube Controller",
            KeyboardMouse => "Keyboard & Mouse",
            Generic => "Generic Gamepad",
        }
    }

    /// The emulation target closest to the pad itself (used as "passthrough").
    pub fn native_output(self) -> OutputKind {
        match self.family() {
            Family::Xbox if self == DeviceKind::Xbox360 => OutputKind::Xbox360,
            Family::Xbox => OutputKind::XboxOne,
            Family::PlayStation if self == DeviceKind::DualShock4 => OutputKind::DualShock4,
            Family::PlayStation => OutputKind::DualSense,
            Family::Nintendo => OutputKind::SwitchPro,
            Family::Generic => OutputKind::XboxOne,
        }
    }
}

/// Virtual controller identities PearController can present to the OS.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OutputKind {
    /// Do not emulate: leave the physical pad visible as-is.
    Off,
    Xbox360,
    XboxOne,
    DualShock4,
    DualSense,
    SwitchPro,
}

impl OutputKind {
    pub const ALL: [OutputKind; 6] =
        [Self::Off, Self::Xbox360, Self::XboxOne, Self::DualShock4, Self::DualSense, Self::SwitchPro];

    pub fn family(self) -> Family {
        match self {
            Self::Off => Family::Generic,
            Self::Xbox360 | Self::XboxOne => Family::Xbox,
            Self::DualShock4 | Self::DualSense => Family::PlayStation,
            Self::SwitchPro => Family::Nintendo,
        }
    }

    /// USB vendor/product IDs of the impersonated controller.
    pub fn usb_ids(self) -> Option<(u16, u16)> {
        match self {
            Self::Off => None,
            Self::Xbox360 => Some((0x045E, 0x028E)),
            Self::XboxOne => Some((0x045E, 0x02EA)),
            Self::DualShock4 => Some((0x054C, 0x09CC)),
            Self::DualSense => Some((0x054C, 0x0CE6)),
            Self::SwitchPro => Some((0x057E, 0x2009)),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Xbox360 => "xbox360",
            Self::XboxOne => "xbox_one",
            Self::DualShock4 => "dualshock4",
            Self::DualSense => "dualsense",
            Self::SwitchPro => "switch_pro",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|k| k.as_str() == s)
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Off => "Off (no emulation)",
            Self::Xbox360 => "Xbox 360 Controller",
            Self::XboxOne => "Xbox One Controller",
            Self::DualShock4 => "DualShock 4",
            Self::DualSense => "DualSense",
            Self::SwitchPro => "Switch Pro Controller",
        }
    }
}

/// What to keep when converting between Nintendo and other families.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayoutMode {
    /// Keep button *positions* (Nintendo B → Xbox A: both are bottom).
    Positional,
    /// Keep button *labels* (Nintendo A → Xbox A).
    Labels,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StickSettings {
    /// Radial dead zone as a fraction of full deflection (0..=0.45).
    pub deadzone: f32,
    /// Output starts at this fraction once outside the dead zone (0..=0.3).
    pub anti_deadzone: f32,
    /// Deflection treated as full (0.7..=1.0).
    pub outer: f32,
    /// Response exponent (1 = linear, >1 = finer near centre).
    pub curve: f32,
    pub invert_y: bool,
}

impl Default for StickSettings {
    fn default() -> Self {
        Self { deadzone: 0.06, anti_deadzone: 0.0, outer: 1.0, curve: 1.0, invert_y: false }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StickTarget {
    Left,
    Right,
}

/// Motion → stick ("gyro aim").
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GyroStick {
    pub target: StickTarget,
    /// Stick fraction per degree/second.
    pub sensitivity: f32,
    /// Only active while these buttons are held (`NONE` = always).
    pub hold: Buttons,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    pub name: String,
    pub output: OutputKind,
    pub layout: LayoutMode,
    pub left: StickSettings,
    pub right: StickSettings,
    /// Trigger dead zone (0..=0.35).
    pub trigger_deadzone: f32,
    /// Analog level that also sets the digital L2/R2 bits (0..=1).
    pub trigger_threshold: f32,
    /// Per source button: target buttons (identity by default).
    pub remap: [Buttons; Buttons::COUNT],
    pub gyro_stick: Option<GyroStick>,
    /// Scale for rumble forwarded back to the physical pad (0..=2).
    pub rumble_scale: f32,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            name: "Default".into(),
            output: OutputKind::XboxOne,
            layout: LayoutMode::Positional,
            left: StickSettings::default(),
            right: StickSettings::default(),
            trigger_deadzone: 0.03,
            trigger_threshold: 0.12,
            remap: identity_remap(),
            gyro_stick: None,
            rumble_scale: 1.0,
        }
    }
}

pub fn identity_remap() -> [Buttons; Buttons::COUNT] {
    let mut r = [Buttons::NONE; Buttons::COUNT];
    for (i, slot) in r.iter_mut().enumerate() {
        *slot = Buttons(1 << i);
    }
    r
}

/// Swap face buttons when labels must be kept across Nintendo ↔ others.
fn swap_faces(b: Buttons) -> Buttons {
    let mut out = b & !(Buttons::SOUTH | Buttons::EAST | Buttons::WEST | Buttons::NORTH);
    out.set(Buttons::SOUTH, b.contains(Buttons::EAST));
    out.set(Buttons::EAST, b.contains(Buttons::SOUTH));
    out.set(Buttons::WEST, b.contains(Buttons::NORTH));
    out.set(Buttons::NORTH, b.contains(Buttons::WEST));
    out
}

fn shape_stick(x: i16, y: i16, s: &StickSettings) -> (i16, i16) {
    let fx = x as f32 / 32767.0;
    let fy = y as f32 / 32767.0;
    let mag = (fx * fx + fy * fy).sqrt();
    let dz = s.deadzone.clamp(0.0, 0.45);
    let outer = s.outer.clamp(0.5, 1.0).max(dz + 0.05);
    if mag <= dz || mag < 1e-6 {
        return (0, 0);
    }
    let mut t = ((mag - dz) / (outer - dz)).min(1.0);
    if (s.curve - 1.0).abs() > 1e-3 {
        t = t.powf(s.curve.clamp(0.2, 4.0));
    }
    let anti = s.anti_deadzone.clamp(0.0, 0.3);
    t = anti + t * (1.0 - anti);
    let k = t / mag;
    let ox = (fx * k).clamp(-1.0, 1.0);
    let mut oy = (fy * k).clamp(-1.0, 1.0);
    if s.invert_y {
        oy = -oy;
    }
    ((ox * 32767.0).round() as i16, (oy * 32767.0).round() as i16)
}

fn shape_trigger(v: u16, deadzone: f32) -> u16 {
    let dz = (deadzone.clamp(0.0, 0.35) * 65535.0) as u32;
    let v = v as u32;
    if v <= dz {
        0
    } else {
        ((v - dz) * 65535 / (65535 - dz).max(1)) as u16
    }
}

/// A profile compiled for the hot path (no allocation per report).
#[derive(Clone, Debug)]
pub struct Mapper {
    profile: Profile,
    swap_labels: bool,
    identity: bool,
    threshold: u16,
}

impl Mapper {
    pub fn new(profile: Profile, source: Family) -> Self {
        let crosses_nintendo = (source == Family::Nintendo) != (profile.output.family() == Family::Nintendo)
            && profile.output != OutputKind::Off;
        let swap_labels = profile.layout == LayoutMode::Labels && crosses_nintendo;
        let identity = profile.remap == identity_remap();
        let threshold = (profile.trigger_threshold.clamp(0.0, 1.0) * 65535.0) as u16;
        Self { profile, swap_labels, identity, threshold }
    }

    pub fn profile(&self) -> &Profile {
        &self.profile
    }

    /// Map one input sample to the output pad state.
    pub fn apply(&self, input: &PadState) -> PadState {
        let p = &self.profile;
        let mut out = *input;
        let (lx, ly) = shape_stick(input.lx, input.ly, &p.left);
        let (rx, ry) = shape_stick(input.rx, input.ry, &p.right);
        out.lx = lx;
        out.ly = ly;
        out.rx = rx;
        out.ry = ry;
        out.lt = shape_trigger(input.lt, p.trigger_deadzone);
        out.rt = shape_trigger(input.rt, p.trigger_deadzone);

        let mut b = input.buttons;
        if self.swap_labels {
            b = swap_faces(b);
        }
        if !self.identity {
            let mut mapped = Buttons::NONE;
            for (i, target) in p.remap.iter().enumerate() {
                if b.0 & (1 << i) != 0 {
                    mapped |= *target;
                }
            }
            b = mapped;
        }
        out.buttons = b;
        out.derive_digital_triggers(self.threshold);
        // A remapped digital L2/R2 should also drive the analog value.
        if b.contains(Buttons::L2) && out.lt == 0 {
            out.lt = 65535;
        }
        if b.contains(Buttons::R2) && out.rt == 0 {
            out.rt = 65535;
        }

        if let (Some(g), Some(Motion { gyro, .. })) = (p.gyro_stick, input.motion) {
            if g.hold == Buttons::NONE || input.buttons.contains(g.hold) {
                let dx = (gyro[1] * g.sensitivity * 32767.0) as i32;
                let dy = (gyro[0] * g.sensitivity * 32767.0) as i32;
                let (sx, sy) = match g.target {
                    StickTarget::Left => (&mut out.lx, &mut out.ly),
                    StickTarget::Right => (&mut out.rx, &mut out.ry),
                };
                *sx = (*sx as i32 - dx).clamp(-32768, 32767) as i16;
                *sy = (*sy as i32 + dy).clamp(-32768, 32767) as i16;
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positional_keeps_positions_labels_swap() {
        let input = PadState { buttons: Buttons::EAST, ..Default::default() }; // Nintendo "A"
        let mut p = Profile { output: OutputKind::XboxOne, ..Default::default() };
        let positional = Mapper::new(p.clone(), Family::Nintendo).apply(&input);
        assert_eq!(positional.buttons, Buttons::EAST); // Xbox B
        p.layout = LayoutMode::Labels;
        let labels = Mapper::new(p.clone(), Family::Nintendo).apply(&input);
        assert_eq!(labels.buttons, Buttons::SOUTH); // Xbox A
                                                    // No swap between two non-Nintendo families.
        let ps = Mapper::new(p, Family::PlayStation).apply(&input);
        assert_eq!(ps.buttons, Buttons::EAST);
    }

    #[test]
    fn deadzone_and_curve() {
        let s = StickSettings { deadzone: 0.1, ..Default::default() };
        assert_eq!(shape_stick(2000, 0, &s), (0, 0));
        let (x, _) = shape_stick(32767, 0, &s);
        assert_eq!(x, 32767);
        let curved = StickSettings { deadzone: 0.0, curve: 2.0, ..Default::default() };
        let (half, _) = shape_stick(16384, 0, &curved);
        assert!((half - 8192).abs() < 64, "{half}");
    }

    #[test]
    fn remap_and_digital_triggers() {
        let mut p = Profile::default();
        p.remap[Buttons::PADDLE1.index().unwrap()] = Buttons::SOUTH;
        let m = Mapper::new(p, Family::Xbox);
        let input = PadState { buttons: Buttons::PADDLE1, rt: 60000, ..Default::default() };
        let out = m.apply(&input);
        assert!(out.pressed(Buttons::SOUTH));
        assert!(!out.pressed(Buttons::PADDLE1));
        assert!(out.pressed(Buttons::R2));
    }

    #[test]
    fn gyro_drives_right_stick() {
        let p = Profile {
            gyro_stick: Some(GyroStick { target: StickTarget::Right, sensitivity: 0.01, hold: Buttons::NONE }),
            right: StickSettings { deadzone: 0.0, ..Default::default() },
            ..Default::default()
        };
        let m = Mapper::new(p, Family::PlayStation);
        let input =
            PadState { motion: Some(Motion { gyro: [10.0, -20.0, 0.0], accel: [0.0; 3] }), ..Default::default() };
        let out = m.apply(&input);
        assert!(out.rx > 0 && out.ry > 0, "{} {}", out.rx, out.ry);
    }
}
