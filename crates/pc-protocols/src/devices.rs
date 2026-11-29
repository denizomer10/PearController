//! USB/Bluetooth vendor & product IDs of supported controllers.

use pc_core::DeviceKind;

pub const VID_MICROSOFT: u16 = 0x045E;
pub const VID_SONY: u16 = 0x054C;
pub const VID_NINTENDO: u16 = 0x057E;

/// Identify a controller from its vendor/product id.
pub fn classify(vid: u16, pid: u16) -> Option<DeviceKind> {
    use DeviceKind::*;
    Some(match (vid, pid) {
        (VID_MICROSOFT, 0x028E | 0x028F | 0x0291 | 0x02A1 | 0x0719) => Xbox360,
        (VID_MICROSOFT, 0x02D1 | 0x02DD | 0x02EA | 0x02E0 | 0x02FD | 0x0B20) => XboxOne,
        (VID_MICROSOFT, 0x0B12 | 0x0B13) => XboxSeries,
        (VID_MICROSOFT, 0x02E3 | 0x0B00 | 0x0B05 | 0x0B22) => XboxElite2,
        (VID_SONY, 0x05C4 | 0x09CC | 0x0BA0) => DualShock4,
        (VID_SONY, 0x0CE6) => DualSense,
        (VID_SONY, 0x0DF2) => DualSenseEdge,
        (VID_NINTENDO, 0x2006) => JoyConLeft,
        (VID_NINTENDO, 0x2007) => JoyConRight,
        (VID_NINTENDO, 0x2009 | 0x200E) => SwitchPro,
        (VID_NINTENDO, 0x2066) => Switch2JoyConRight,
        (VID_NINTENDO, 0x2067) => Switch2JoyConLeft,
        (VID_NINTENDO, 0x2069) => Switch2Pro,
        (VID_NINTENDO, 0x2073) => Switch2GameCube,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_ids() {
        assert_eq!(classify(0x054C, 0x0CE6), Some(DeviceKind::DualSense));
        assert_eq!(classify(0x045E, 0x0B12), Some(DeviceKind::XboxSeries));
        assert_eq!(classify(0x057E, 0x2069), Some(DeviceKind::Switch2Pro));
        assert_eq!(classify(0x1234, 0x5678), None);
    }
}
