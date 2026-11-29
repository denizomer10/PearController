//! Settings file: a small INI dialect, human-editable and dependency-free.
//!
//! ```ini
//! [settings]
//! start_minimized = true
//!
//! [profile "Default"]
//! output = xbox_one
//! layout = positional
//! left.deadzone = 0.06
//! remap.paddle1 = south
//! gyro.target = right
//! gyro.sensitivity = 0.01
//!
//! [device "054c:0ce6"]
//! profile = Default
//! ```

use crate::kbm::{key_from_name, key_name, BindTarget, KbmProfile};
use crate::pad::Buttons;
use crate::profile::{GyroStick, LayoutMode, OutputKind, Profile, StickSettings, StickTarget};
use std::fmt::Write as _;

#[derive(Clone, Debug, PartialEq)]
pub struct General {
    pub start_minimized: bool,
    pub launch_at_login: bool,
    /// UI refresh rate while the window is visible (Hz).
    pub ui_refresh_hz: u32,
    /// Hide physical pads from other applications while emulating.
    pub hide_physical: bool,
    /// Raise input threads to real-time/high priority.
    pub high_priority: bool,
}

impl Default for General {
    fn default() -> Self {
        Self {
            start_minimized: false,
            launch_at_login: false,
            ui_refresh_hz: 60,
            hide_physical: true,
            high_priority: true,
        }
    }
}

/// Which profile a physical device uses. `matcher` is `vid:pid` (hex) or a
/// device id string.
#[derive(Clone, Debug, PartialEq)]
pub struct DeviceRule {
    pub matcher: String,
    pub profile: String,
    pub enabled: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub general: General,
    pub profiles: Vec<Profile>,
    pub devices: Vec<DeviceRule>,
    pub kbm: KbmProfile,
}

/// Device id of the captured keyboard & mouse.
pub const KBM_DEVICE_ID: &str = "kbm";
/// Profile used by the captured keyboard & mouse (no stick dead zones: the
/// keyboard/mouse model produces exact deflections).
pub const KBM_PROFILE: &str = "Keyboard & Mouse";

impl Default for Settings {
    fn default() -> Self {
        Self {
            general: General::default(),
            profiles: vec![Profile::default()],
            devices: Vec::new(),
            kbm: KbmProfile::default(),
        }
    }
}

impl Settings {
    /// Make sure the keyboard & mouse profile and its device rule exist.
    pub fn ensure_kbm_profile(&mut self) {
        if self.profile(KBM_PROFILE).is_none() {
            let zero = StickSettings { deadzone: 0.0, ..StickSettings::default() };
            self.profiles.push(Profile {
                name: KBM_PROFILE.into(),
                left: zero,
                right: zero,
                trigger_deadzone: 0.0,
                ..Profile::default()
            });
        }
        if !self.devices.iter().any(|r| r.matcher == KBM_DEVICE_ID) {
            self.devices.push(DeviceRule { matcher: KBM_DEVICE_ID.into(), profile: KBM_PROFILE.into(), enabled: true });
        }
    }

    pub fn profile(&self, name: &str) -> Option<&Profile> {
        self.profiles.iter().find(|p| p.name == name)
    }

    /// Profile for a device (`vid`/`pid` and its stable id), falling back to the first profile.
    pub fn profile_for(&self, vid: u16, pid: u16, id: &str) -> (&Profile, bool) {
        let key = format!("{vid:04x}:{pid:04x}");
        let rule =
            self.devices.iter().find(|r| r.matcher == id).or_else(|| self.devices.iter().find(|r| r.matcher == key));
        let enabled = rule.map_or(true, |r| r.enabled);
        let profile = rule.and_then(|r| self.profile(&r.profile)).or_else(|| self.profiles.first());
        (profile.unwrap_or_else(|| default_profile()), enabled)
    }

    pub fn to_ini(&self) -> String {
        let mut s = String::new();
        let g = &self.general;
        let _ = writeln!(s, "[settings]");
        let _ = writeln!(s, "start_minimized = {}", g.start_minimized);
        let _ = writeln!(s, "launch_at_login = {}", g.launch_at_login);
        let _ = writeln!(s, "ui_refresh_hz = {}", g.ui_refresh_hz);
        let _ = writeln!(s, "hide_physical = {}", g.hide_physical);
        let _ = writeln!(s, "high_priority = {}", g.high_priority);
        for p in &self.profiles {
            let _ = writeln!(s, "\n[profile \"{}\"]", p.name);
            let _ = writeln!(s, "output = {}", p.output.as_str());
            let _ = writeln!(s, "layout = {}", if p.layout == LayoutMode::Labels { "labels" } else { "positional" });
            for (prefix, st) in [("left", &p.left), ("right", &p.right)] {
                let _ = writeln!(s, "{prefix}.deadzone = {}", st.deadzone);
                let _ = writeln!(s, "{prefix}.anti_deadzone = {}", st.anti_deadzone);
                let _ = writeln!(s, "{prefix}.outer = {}", st.outer);
                let _ = writeln!(s, "{prefix}.curve = {}", st.curve);
                let _ = writeln!(s, "{prefix}.invert_y = {}", st.invert_y);
            }
            let _ = writeln!(s, "trigger.deadzone = {}", p.trigger_deadzone);
            let _ = writeln!(s, "trigger.threshold = {}", p.trigger_threshold);
            let _ = writeln!(s, "rumble_scale = {}", p.rumble_scale);
            for (i, target) in p.remap.iter().enumerate() {
                let src = Buttons(1 << i);
                if *target != src {
                    let _ = writeln!(s, "remap.{} = {}", src.name().unwrap_or("?"), buttons_to_str(*target));
                }
            }
            if let Some(gs) = p.gyro_stick {
                let _ = writeln!(s, "gyro.target = {}", if gs.target == StickTarget::Left { "left" } else { "right" });
                let _ = writeln!(s, "gyro.sensitivity = {}", gs.sensitivity);
                let _ = writeln!(s, "gyro.hold = {}", buttons_to_str(gs.hold));
            }
        }
        let k = &self.kbm;
        let _ = writeln!(s, "\n[kbm]");
        let _ = writeln!(s, "enabled = {}", k.enabled);
        let _ = writeln!(s, "toggle = {}", key_name(k.toggle_key).unwrap_or_else(|| "f8".into()));
        let _ = writeln!(
            s,
            "mouse.stick = {}",
            match k.mouse_stick {
                Some(StickTarget::Left) => "left",
                Some(StickTarget::Right) => "right",
                None => "none",
            }
        );
        let _ = writeln!(s, "mouse.sensitivity = {}", k.mouse_sensitivity);
        let _ = writeln!(s, "mouse.curve = {}", k.mouse_curve);
        let _ = writeln!(s, "mouse.anti_deadzone = {}", k.mouse_anti_deadzone);
        let _ = writeln!(s, "mouse.smoothing_ms = {}", k.mouse_smoothing_ms);
        let _ = writeln!(s, "walk_scale = {}", k.walk_scale);
        for (key, target) in &k.binds {
            if let Some(name) = key_name(*key) {
                let _ = writeln!(s, "bind.{name} = {}", target.name());
            }
        }
        for d in &self.devices {
            let _ = writeln!(s, "\n[device \"{}\"]", d.matcher);
            let _ = writeln!(s, "profile = {}", d.profile);
            let _ = writeln!(s, "enabled = {}", d.enabled);
        }
        s
    }

    /// Parse settings; unknown keys are ignored and bad values keep defaults.
    /// Returns the settings plus a list of warnings (line: message).
    pub fn from_ini(text: &str) -> (Self, Vec<String>) {
        let mut settings = Settings {
            general: General::default(),
            profiles: Vec::new(),
            devices: Vec::new(),
            kbm: KbmProfile::default(),
        };
        let mut kbm_binds_seen = false;
        let mut warnings = Vec::new();
        enum Section {
            None,
            General,
            Profile(usize),
            Device(usize),
            Kbm,
        }
        let mut section = Section::None;
        for (ln, raw) in text.lines().enumerate() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
                continue;
            }
            if let Some(head) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                let (kind, arg) = match head.split_once(' ') {
                    Some((k, a)) => (k.trim(), a.trim().trim_matches('"').to_string()),
                    None => (head.trim(), String::new()),
                };
                section = match kind {
                    "settings" => Section::General,
                    "kbm" => Section::Kbm,
                    "profile" => {
                        settings.profiles.push(Profile { name: arg, ..Profile::default() });
                        Section::Profile(settings.profiles.len() - 1)
                    }
                    "device" => {
                        settings.devices.push(DeviceRule { matcher: arg, profile: String::new(), enabled: true });
                        Section::Device(settings.devices.len() - 1)
                    }
                    other => {
                        warnings.push(format!("{}: unknown section [{other}]", ln + 1));
                        Section::None
                    }
                };
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                warnings.push(format!("{}: expected key = value", ln + 1));
                continue;
            };
            let (key, value) = (key.trim(), value.trim());
            let ok = match &section {
                Section::General => apply_general(&mut settings.general, key, value),
                Section::Profile(i) => apply_profile(&mut settings.profiles[*i], key, value),
                Section::Device(i) => {
                    let d = &mut settings.devices[*i];
                    match key {
                        "profile" => {
                            d.profile = value.to_string();
                            true
                        }
                        "enabled" => parse_bool(value).map(|v| d.enabled = v).is_some(),
                        _ => false,
                    }
                }
                Section::Kbm => {
                    if key.starts_with("bind.") && !kbm_binds_seen {
                        // An explicit bind list replaces the defaults.
                        kbm_binds_seen = true;
                        settings.kbm.binds.clear();
                    }
                    apply_kbm(&mut settings.kbm, key, value)
                }
                Section::None => false,
            };
            if !ok {
                warnings.push(format!("{}: ignored `{key} = {value}`", ln + 1));
            }
        }
        if settings.profiles.is_empty() {
            settings.profiles.push(Profile::default());
        }
        (settings, warnings)
    }
}

fn default_profile() -> &'static Profile {
    static P: std::sync::OnceLock<Profile> = std::sync::OnceLock::new();
    P.get_or_init(Profile::default)
}

fn parse_bool(v: &str) -> Option<bool> {
    match v {
        "true" | "yes" | "on" | "1" => Some(true),
        "false" | "no" | "off" | "0" => Some(false),
        _ => None,
    }
}

fn parse_f32(v: &str, lo: f32, hi: f32) -> Option<f32> {
    v.parse::<f32>().ok().filter(|f| f.is_finite()).map(|f| f.clamp(lo, hi))
}

pub fn buttons_to_str(b: Buttons) -> String {
    if b == Buttons::NONE {
        return "none".into();
    }
    b.iter().filter_map(|x| x.name()).collect::<Vec<_>>().join("|")
}

pub fn buttons_from_str(s: &str) -> Option<Buttons> {
    if s == "none" {
        return Some(Buttons::NONE);
    }
    let mut out = Buttons::NONE;
    for part in s.split('|') {
        out |= Buttons::from_name(part.trim())?;
    }
    Some(out)
}

fn apply_kbm(k: &mut KbmProfile, key: &str, value: &str) -> bool {
    if let Some(name) = key.strip_prefix("bind.") {
        return match (key_from_name(name), BindTarget::parse(value)) {
            (Some(code), Some(t)) => {
                k.binds.push((code, t));
                true
            }
            (Some(_), None) if value == "none" => true,
            _ => false,
        };
    }
    match key {
        "enabled" => parse_bool(value).map(|v| k.enabled = v).is_some(),
        "toggle" => key_from_name(value).map(|c| k.toggle_key = c).is_some(),
        "mouse.stick" => {
            k.mouse_stick = match value {
                "left" => Some(StickTarget::Left),
                "right" => Some(StickTarget::Right),
                "none" => None,
                _ => return false,
            };
            true
        }
        "mouse.sensitivity" => parse_f32(value, 0.05, 20.0).map(|v| k.mouse_sensitivity = v).is_some(),
        "mouse.curve" => parse_f32(value, 0.2, 4.0).map(|v| k.mouse_curve = v).is_some(),
        "mouse.anti_deadzone" => parse_f32(value, 0.0, 0.9).map(|v| k.mouse_anti_deadzone = v).is_some(),
        "mouse.smoothing_ms" => parse_f32(value, 0.0, 100.0).map(|v| k.mouse_smoothing_ms = v).is_some(),
        "walk_scale" => parse_f32(value, 0.05, 1.0).map(|v| k.walk_scale = v).is_some(),
        _ => false,
    }
}

fn apply_general(g: &mut General, key: &str, value: &str) -> bool {
    match key {
        "start_minimized" => parse_bool(value).map(|v| g.start_minimized = v).is_some(),
        "launch_at_login" => parse_bool(value).map(|v| g.launch_at_login = v).is_some(),
        "ui_refresh_hz" => value.parse::<u32>().ok().map(|v| g.ui_refresh_hz = v.clamp(10, 240)).is_some(),
        "hide_physical" => parse_bool(value).map(|v| g.hide_physical = v).is_some(),
        "high_priority" => parse_bool(value).map(|v| g.high_priority = v).is_some(),
        _ => false,
    }
}

fn apply_stick(s: &mut StickSettings, key: &str, value: &str) -> bool {
    match key {
        "deadzone" => parse_f32(value, 0.0, 0.45).map(|v| s.deadzone = v).is_some(),
        "anti_deadzone" => parse_f32(value, 0.0, 0.3).map(|v| s.anti_deadzone = v).is_some(),
        "outer" => parse_f32(value, 0.5, 1.0).map(|v| s.outer = v).is_some(),
        "curve" => parse_f32(value, 0.2, 4.0).map(|v| s.curve = v).is_some(),
        "invert_y" => parse_bool(value).map(|v| s.invert_y = v).is_some(),
        _ => false,
    }
}

fn apply_profile(p: &mut Profile, key: &str, value: &str) -> bool {
    if let Some(k) = key.strip_prefix("left.") {
        return apply_stick(&mut p.left, k, value);
    }
    if let Some(k) = key.strip_prefix("right.") {
        return apply_stick(&mut p.right, k, value);
    }
    if let Some(src) = key.strip_prefix("remap.") {
        let (Some(src), Some(dst)) = (Buttons::from_name(src), buttons_from_str(value)) else {
            return false;
        };
        p.remap[src.index().unwrap_or(0)] = dst;
        return true;
    }
    if let Some(k) = key.strip_prefix("gyro.") {
        let g = p.gyro_stick.get_or_insert(GyroStick {
            target: StickTarget::Right,
            sensitivity: 0.01,
            hold: Buttons::NONE,
        });
        return match k {
            "target" => match value {
                "left" => {
                    g.target = StickTarget::Left;
                    true
                }
                "right" => {
                    g.target = StickTarget::Right;
                    true
                }
                _ => false,
            },
            "sensitivity" => parse_f32(value, 0.0, 1.0).map(|v| g.sensitivity = v).is_some(),
            "hold" => buttons_from_str(value).map(|v| g.hold = v).is_some(),
            _ => false,
        };
    }
    match key {
        "output" => OutputKind::parse(value).map(|v| p.output = v).is_some(),
        "layout" => match value {
            "labels" => {
                p.layout = LayoutMode::Labels;
                true
            }
            "positional" => {
                p.layout = LayoutMode::Positional;
                true
            }
            _ => false,
        },
        "trigger.deadzone" => parse_f32(value, 0.0, 0.35).map(|v| p.trigger_deadzone = v).is_some(),
        "trigger.threshold" => parse_f32(value, 0.0, 1.0).map(|v| p.trigger_threshold = v).is_some(),
        "rumble_scale" => parse_f32(value, 0.0, 2.0).map(|v| p.rumble_scale = v).is_some(),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ini_round_trip() {
        let mut s = Settings::default();
        s.general.start_minimized = true;
        let mut p = Profile {
            name: "FPS".into(),
            output: OutputKind::DualSense,
            layout: LayoutMode::Labels,
            ..Default::default()
        };
        p.left.deadzone = 0.1;
        p.right.curve = 1.5;
        p.remap[Buttons::PADDLE1.index().unwrap()] = Buttons::SOUTH | Buttons::R1;
        p.gyro_stick = Some(GyroStick { target: StickTarget::Right, sensitivity: 0.02, hold: Buttons::L2 });
        s.profiles.push(p);
        s.devices.push(DeviceRule { matcher: "054c:0ce6".into(), profile: "FPS".into(), enabled: true });
        s.kbm.enabled = true;
        s.kbm.mouse_sensitivity = 2.5;
        s.kbm.binds.truncate(3);
        s.ensure_kbm_profile();
        let text = s.to_ini();
        let (back, warnings) = Settings::from_ini(&text);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(back, s);
        let (prof, enabled) = back.profile_for(0x054C, 0x0CE6, "usb-1");
        assert_eq!(prof.name, "FPS");
        assert!(enabled);
        assert_eq!(back.profile_for(0x045E, 0x0B12, "x").0.name, "Default");
        assert_eq!(back.profile_for(0, 0, KBM_DEVICE_ID).0.left.deadzone, 0.0);
    }

    #[test]
    fn bad_values_warn_but_keep_defaults() {
        let (s, w) = Settings::from_ini("[profile \"A\"]\noutput = ps9\nleft.deadzone = 9\n[bogus]\nx\n");
        assert_eq!(s.profiles[0].output, OutputKind::XboxOne);
        assert_eq!(s.profiles[0].left.deadzone, 0.45);
        assert_eq!(w.len(), 3, "{w:?}");
    }
}
