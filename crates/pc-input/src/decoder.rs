//! Per-device report decoding, shared by every platform backend.

use pc_core::io::Transport;
use pc_core::{DeviceKind, PadState};
use pc_protocols::nintendo::{switch1, switch2};
use pc_protocols::sony::{self, SonyModel};
use pc_protocols::xbox;

/// Something the backend must do right after opening a device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InitStep {
    /// Send this output report.
    Output(Vec<u8>),
    /// Read this feature report (some pads switch to full reports when the
    /// host reads their calibration).
    GetFeature { id: u8, len: usize },
}

/// Stateful decoder for one physical device.
#[derive(Clone, Debug)]
pub struct Decoder {
    pub kind: DeviceKind,
    pub transport: Transport,
    gip_state: PadState,
    sw1_left: switch1::StickCal,
    sw1_right: switch1::StickCal,
    sw2_cal: switch2::StickCal,
}

impl Decoder {
    pub fn new(kind: DeviceKind, transport: Transport) -> Self {
        Self {
            kind,
            transport,
            gip_state: PadState::default(),
            sw1_left: Default::default(),
            sw1_right: Default::default(),
            sw2_cal: Default::default(),
        }
    }

    /// Whether this decoder understands the device's raw reports.
    pub fn supports(kind: DeviceKind) -> bool {
        !matches!(kind, DeviceKind::Generic | DeviceKind::KeyboardMouse)
    }

    /// Steps to run once after the device is opened.
    pub fn init_steps(&self) -> Vec<InitStep> {
        use DeviceKind::*;
        match self.kind {
            DualSense | DualSenseEdge if self.transport == Transport::Bluetooth => {
                vec![InitStep::GetFeature { id: 0x05, len: 41 }]
            }
            DualShock4 if self.transport == Transport::Bluetooth => {
                vec![InitStep::GetFeature { id: 0x02, len: 37 }]
            }
            SwitchPro | JoyConLeft | JoyConRight => {
                let mut v = Vec::new();
                if self.transport == Transport::Usb {
                    // Handshake, then disable the USB timeout so the pad keeps streaming.
                    v.push(InitStep::Output(vec![0x80, 0x02]));
                    v.push(InitStep::Output(vec![0x80, 0x04]));
                }
                v.push(InitStep::Output(switch1::full_mode(0)));
                v.push(InitStep::Output(switch1::enable_imu(1)));
                v.push(InitStep::Output(switch1::enable_vibration(2)));
                v.push(InitStep::Output(switch1::player_lights(3, 0x01)));
                // Factory stick calibration; the reply (0x21/0x10) is picked up by `decode`.
                v.push(InitStep::Output(switch1::spi_read(4, 0x603D, 18)));
                v
            }
            _ => Vec::new(),
        }
    }

    /// Use the factory stick calibration read from SPI `0x603D` (18 bytes).
    pub fn set_switch1_calibration(&mut self, spi_603d: &[u8]) {
        if spi_603d.len() >= 18 && spi_603d[..18].iter().any(|&b| b != 0xFF) {
            self.sw1_left = switch1::StickCal::from_spi(&spi_603d[0..9], false);
            self.sw1_right = switch1::StickCal::from_spi(&spi_603d[9..18], true);
        }
    }

    /// Decode one input report (including the report id byte).
    pub fn decode(&mut self, report: &[u8]) -> Option<PadState> {
        use DeviceKind::*;
        match self.kind {
            DualSense | DualSenseEdge => sony::parse_input(SonyModel::DualSense, report),
            DualShock4 => sony::parse_input(SonyModel::DualShock4, report),
            Xbox360 => xbox::x360_parse(report),
            XboxOne | XboxSeries | XboxElite2 => {
                if self.transport == Transport::Usb {
                    xbox::gip_parse(report, &mut self.gip_state).then_some(self.gip_state)
                } else {
                    xbox::bt_parse(report)
                }
            }
            SwitchPro | JoyConLeft | JoyConRight => {
                // SPI read reply carrying the factory stick calibration.
                if report.len() >= 38 && report[0] == 0x21 && report[14] == 0x10 {
                    let addr = u32::from_le_bytes([report[15], report[16], report[17], report[18]]);
                    if addr == 0x603D {
                        let cal = report[20..38].to_vec();
                        self.set_switch1_calibration(&cal);
                    }
                }
                switch1::parse(report, &self.sw1_left, &self.sw1_right)
            }
            Switch2Pro | Switch2JoyConLeft | Switch2JoyConRight | Switch2GameCube => {
                switch2::parse(self.kind, report, &mut self.sw2_cal)
            }
            JoyConPair | Switch2JoyConPair | KeyboardMouse | Generic => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pc_core::Buttons;
    use pc_protocols::sony::SonyEncoder;

    #[test]
    fn decodes_emulated_dualsense() {
        let mut d = Decoder::new(DeviceKind::DualSense, Transport::Usb);
        let s = PadState { buttons: Buttons::SOUTH, lx: 10000, ..Default::default() };
        let r = SonyEncoder::default().dualsense_usb(&s);
        let back = d.decode(&r).unwrap();
        assert!(back.pressed(Buttons::SOUTH));
        assert!(d.init_steps().is_empty());
        assert_eq!(Decoder::new(DeviceKind::DualSense, Transport::Bluetooth).init_steps().len(), 1);
    }

    #[test]
    fn switch_usb_init_starts_with_handshake() {
        let steps = Decoder::new(DeviceKind::SwitchPro, Transport::Usb).init_steps();
        assert_eq!(steps[0], InitStep::Output(vec![0x80, 0x02]));
        assert!(steps.len() >= 5);
    }
}
